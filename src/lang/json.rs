//! JSON and JSONL summarizer.
//!
//! One summarizer for `.json`, `.jsonl` and `.ndjson`, because the two are the
//! same grammar with a different document boundary: a `.json` is one value, a
//! `.jsonl` is N of them, one per line.
//!
//! ## What it reports
//!
//! The right summary depends on what the file *is*, so the first question is the
//! shape, and `metadata.shape` answers it:
//!
//! | shape | items |
//! | --- | --- |
//! | `object` | one per top-level key, spanning the key and its value |
//! | `array` | the first few elements, the last element, and a count |
//! | `jsonl` | one per field in the union of keys across the first 100 records |
//! | `jsonl-unbounded` | the same, for a file too large to scan in full |
//!
//! A `.json` that does not parse reports `metadata.valid_json=false` plus the
//! error and its line — *and still reports the items it found before the
//! error*. A file with a syntax error is worth knowing about, and it is not the
//! same thing as a file with no structure: an 80-key config with one trailing
//! comma has 79 keys and one defect, and a summary that reported the defect by
//! saying nothing else would be the wrong way round.
//!
//! ## Why a parser, when every other summarizer is a scanner
//!
//! Because JSON's grammar is closed, tiny and unambiguous. There is no mid-edit
//! prefix to tolerate and no dialect to guess at — the reasons the Haskell and
//! TypeScript summarizers scan do not apply. A real parse gives exact byte spans
//! for every key, which is the thing a scanner cannot do here: the indent-floor
//! heuristic lands *inside* a nested array element and reports the "key" as a
//! bare `{`.
//!
//! `serde_json` is already a dependency (it renders our own `-o json`), and it
//! would parse this correctly too — but it discards byte offsets, and spans
//! reconstructed by searching for the key again are wrong exactly when the file
//! is interesting (the same key at two depths, a repeated value). So this module
//! carries a recursive-descent parser whose whole product is spans. The
//! hand-written parser is not taken on trust: `tests/json.rs` cross-checks every
//! `valid_json` verdict against `serde_json` on real files, so the reference
//! implementation adjudicates everywhere the two disagree about acceptance.
//!
//! ## The ways a file can be too big
//!
//! * **Deep nesting.** A pathological `[[[[…]]]]` would blow the stack if the
//!   descent were unbounded, so nesting stops at [`MAX_DEPTH`] — 128,
//!   deliberately the limit `serde_json` uses by default, so a document called
//!   invalid here is a document the reference parser rejects too.
//! * **A huge array.** 10,000 elements is never 10,000 items and never one
//!   useless blob: the head, the tail and the count.
//! * **A huge JSONL.** The 1.6 GB capture file in the corpus is the case. Record
//!   counting and key collection stop after [`UNBOUNDED_SCAN_BYTES`], `shape`
//!   becomes `jsonl-unbounded`, and `metadata.records_exact=false` marks the
//!   count as a lower bound.
//!
//!   What this does *not* claim: the file's bytes are already resident in
//!   [`Source`](crate::Source) before any summarizer runs, and that is
//!   crate-wide and unchanged by this module. What is guaranteed here is that no
//!   structure proportional to the file is ever built — no `Value` tree, no
//!   per-record allocation, and allocation for a key only when the key is
//!   emitted.
//!
//! ## `--no-noise`
//!
//! It drops nothing here, deliberately. In a log `--no-noise` drops sections and
//! passing steps; in a JSON file every item *is* the structure, and dropping
//! keys would answer "what is in this file" with less than the file has.

use std::collections::BTreeMap;

use crate::item::{Item, ItemKind};
use crate::scan::{collapse, truncate};
use crate::source::{Source, Span};
use crate::summarize::{Summarize, SummaryOptions};
use crate::Summary;

pub struct Json;

/// Deepest `{`/`[` nesting the parser will descend.
///
/// Matches `serde_json`'s default recursion limit, so "we call it invalid" and
/// "the reference parser calls it invalid" are the same set of files rather than
/// two slightly different sets.
const MAX_DEPTH: usize = 128;

/// Most items one file may report.
///
/// The roadmap's budget is one item per eight lines; an object with 5,000
/// top-level keys would break it by three orders of magnitude. The whole
/// document is still walked, so the counts stay exact and `metadata.items_shown`
/// reports that the list is capped. (`keys_shown` is the same number under its
/// JSON-specific name, kept because it is the one this format has always used.)
const ITEM_BUDGET: usize = 200;

/// Array elements shown from the front, before the tail.
const HEAD_ELEMENTS: usize = 5;

/// Records whose keys form the `jsonl` key union.
const RECORD_KEY_SAMPLE: usize = 100;

/// A JSONL line longer than this is counted as a record but not key-scanned.
///
/// One line per record is the format's premise; a line this long is a different
/// kind of file (a capture, a minified document), and decoding its keys costs
/// more than the field list is worth.
const MAX_RECORD_BYTES: usize = 1 << 20;

/// Bytes of a JSONL file scanned for the record count and the key union.
///
/// Past this, `shape` is `jsonl-unbounded` and the count is a lower bound. 32 MiB
/// is forty times the largest JSONL in the corpus apart from the 1.6 GB capture.
const UNBOUNDED_SCAN_BYTES: usize = 32 << 20;

/// Characters of a scalar value kept as a preview.
const PREVIEW_CHARS: usize = 60;

impl Summarize for Json {
    fn name(&self) -> &'static str {
        "json"
    }

    fn summarize(&self, source: &Source, opts: &SummaryOptions) -> Summary {
        // A `.jsonl` name decides the shape outright: the file's premise is one
        // record per line, and a single object spread over several lines must
        // not be read as a dozen broken records.
        if matches!(extension_of(source).as_str(), "jsonl" | "ndjson") {
            return summarize_jsonl(source, opts);
        }
        summarize_json_document(source, opts)
    }
}

/// Summarize a file whose name says `.json`: one value, or records if it turns
/// out to hold several.
fn summarize_json_document(source: &Source, opts: &SummaryOptions) -> Summary {
    let bytes = source.raw_bytes();
    let mut p = Parser::new(bytes);
    p.ws();

    let shape = match p.peek() {
        Some(b'{') => Shape::Object,
        Some(b'[') => Shape::Array,
        // Anything else is a scalar document (`42`, `"text"`, `null`). It has no
        // structure to report, and it is summarized through the JSONL path so it
        // still gets one honest "one record, no keys" answer rather than looking
        // like a failure.
        _ if p.is_scalar_start() => Shape::Scalar,
        _ => Shape::Invalid,
    };

    let mut drafts = Vec::new();
    // Every member or element is counted, whether or not it is emitted: the
    // count is a property of the file, and the item cap is a property of the
    // report.
    let mut count = 0usize;
    // The last element of an array, kept until the array is known to have ended
    // — only then is it the *tail* rather than one of the first few.
    let mut tail: Option<Draft> = None;

    let result = match shape {
        Shape::Object => p.object_members(0, &mut |m| {
            count += 1;
            if drafts.len() < ITEM_BUDGET {
                drafts.push(m.into_draft());
            }
        }),
        Shape::Array => p.array_elements(0, &mut |index, span, kind| {
            count += 1;
            let element = element_draft(index, span, kind, &bytes[span.start..span.end]);
            if index < HEAD_ELEMENTS {
                drafts.push(element);
            } else if count > HEAD_ELEMENTS {
                // Supersedes the previous candidate; whatever is left when the
                // array ends is the last element.
                tail = Some(element);
            }
        }),
        Shape::Scalar => p.skip_value(0).map(|_| count = 1),
        Shape::Invalid => Err(p.err("unexpected end of input")),
    };

    // A `.json` holding several top-level values is a `.jsonl` with the wrong
    // name. The giveaway is real data where the document should have ended: that
    // is a shape decision, not a syntax error, and reporting it as one would put
    // a defect in `metadata` for a file that is perfectly well-formed JSONL.
    if result.is_ok() && p.trailing_junk().is_some() {
        return summarize_jsonl(source, opts);
    }

    if shape == Shape::Array {
        if let Some(tail) = tail {
            drafts.push(tail);
        }
    }

    let error = match result {
        Ok(()) => None,
        Err(e) => Some((e.at.min(bytes.len()), e.msg)),
    };
    finish(source, opts, shape, drafts, count, error)
}

// ---- shapes ----

/// What the file is, from the point of view of "how should this be summarized".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    Object,
    Array,
    /// A bare scalar, or a `.json` that turned out to be JSONL.
    Scalar,
    /// Nothing that could begin a document.
    Invalid,
}

/// An item before it is anchored to the source.
struct Draft {
    kind: ItemKind,
    label: String,
    span: Span,
    extras: Vec<(&'static str, String)>,
}

impl Draft {
    fn new(kind: ItemKind, label: impl Into<String>, span: Span) -> Draft {
        Draft {
            kind,
            label: label.into(),
            span,
            extras: Vec::new(),
        }
    }

    fn extra(mut self, key: &'static str, value: impl Into<String>) -> Draft {
        let value = value.into();
        if !value.is_empty() {
            self.extras.push((key, value));
        }
        self
    }
}

/// Widen a parser span to the whole item: back to the start of its line, forward
/// over the separators that follow it.
///
/// Both halves exist for the same reason, and it is the reason every summarizer
/// in this crate does the same thing: an item's span must cover its own line, so
/// the indentation in front of it and the punctuation behind it belong to
/// *something*. A span stopping at the key's opening quote leaves the two spaces
/// of indentation owned by nothing; one stopping at the value's last byte leaves
/// the comma owned by nothing. Either way real content sits in the gap between
/// two items, which is what `tests/properties.rs` P3a forbids.
///
/// It is a *sequential* pass, because the two halves interact: absorbing the
/// indentation in front of item B can run back into item A's absorbed comma.
/// Clamping B's start to A's end makes the two touch instead, which is the
/// relationship `Summary` requires.
fn widen_all(source: &Source, drafts: &mut [Draft]) {
    let bytes = source.raw_bytes();
    let mut prev_end = 0usize;
    for draft in drafts.iter_mut() {
        let start = member_start(bytes, draft.span.start).max(prev_end);
        let end = absorb_separators(bytes, draft.span.end).max(start);
        draft.span = Span::new(start, end);
        prev_end = end;
    }
}

/// Where an item's span begins: the start of its line, or the opening bracket of
/// the container it is the first member of.
///
/// The line start is the usual answer, and nothing but spaces and tabs is backed
/// over, so a span never starts on a previous line. The bracket case exists
/// because a `.jsonl` record is a whole object on one line: its first field's line
/// start is the `{`, and leaving that brace owned by nothing would put real bytes
/// between the record's own fields. The bracket must itself begin a line, so a
/// nested `{` mid-line does not move a span backwards into its parent's content.
fn member_start(bytes: &[u8], at: usize) -> usize {
    let line_start = {
        let mut j = at;
        while j > 0 && matches!(bytes[j - 1], b' ' | b'\t') {
            j -= 1;
        }
        if j == 0 || bytes[j - 1] == b'\n' {
            j
        } else {
            at
        }
    };
    if line_start == 0 || !matches!(bytes[line_start - 1], b'{' | b'[') {
        return line_start;
    }
    let mut k = line_start - 1;
    while k > 0 && matches!(bytes[k - 1], b' ' | b'\t') {
        k -= 1;
    }
    if k == 0 || bytes[k - 1] == b'\n' {
        k
    } else {
        line_start
    }
}

/// Absorb the punctuation that follows a member: a `,` on the same line, and any
/// run of closing brackets (across newlines), plus the whitespace between them.
///
/// Both halves are shapes real JSON takes and neither is optional:
///
/// * A `,` separates this member from the next, and the next member's span starts
///   at its key, so leaving the comma unowned puts real bytes between two items.
/// * A `}` or `]` closes a container that ends on its own line — the way every
///   pretty-printed document ends — and it belongs to the member above it, which
///   is the last thing in that container.
///
/// The two are absorbed under different rules on purpose. A comma is only taken
/// on the same line, so a minified document's members stay distinct; a closing
/// bracket is taken across newlines, because that is where pretty-printed
/// closers sit. A `,` after a closer is not absorbed, so the loop stops at the
/// boundary between two siblings.
fn absorb_separators(bytes: &[u8], end: usize) -> usize {
    let mut probe = end;

    // A trailing comma, on this line only.
    let mut k = probe;
    while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
        k += 1;
    }
    if k < bytes.len() && bytes[k] == b',' {
        probe = k + 1;
        while probe < bytes.len() && matches!(bytes[probe], b' ' | b'\t') {
            probe += 1;
        }
    }

    // Closing brackets that terminate the enclosing container.
    loop {
        let mut k = probe;
        while k < bytes.len() && matches!(bytes[k], b' ' | b'\t' | b'\r' | b'\n') {
            k += 1;
        }
        if k < bytes.len() && matches!(bytes[k], b'}' | b']') {
            probe = k + 1;
        } else {
            break;
        }
    }
    probe
}

/// Build the summary: anchor the drafts, apply the filters, attach metadata.
fn finish(
    source: &Source,
    opts: &SummaryOptions,
    shape: Shape,
    drafts: Vec<Draft>,
    count: usize,
    error: Option<(usize, &'static str)>,
) -> Summary {
    // Counted before the kinds filter, so `-k element` on an object still
    // reports how many keys the file has: the filter decides what is *shown*,
    // and the metadata describes the file.
    let key_count = drafts.iter().filter(|d| d.kind == ItemKind::Key).count();
    let elements = drafts.iter().filter(|d| d.kind == ItemKind::Element).count();

    let mut drafts = drafts;
    widen_all(source, &mut drafts);
    let items: Vec<Item> = drafts
        .into_iter()
        .filter(|d| opts.wants_kind(d.kind))
        .map(|d| {
            let mut item = Item::new(d.kind, d.label, d.span);
            for (key, value) in d.extras {
                item = item.with_extra(key, value);
            }
            item.anchor(source);
            item
        })
        .collect();

    let mut summary = Summary::new(source, Json.name(), items)
        .with_metadata("shape", shape.as_str())
        .with_metadata("valid_json", bool_str(error.is_none()));
    summary = match shape {
        Shape::Object => summary
            .with_metadata("top_level_keys", count.to_string())
            .with_metadata("items_shown", key_count.to_string())
            .with_metadata("keys_shown", key_count.to_string()),
        Shape::Array => summary
            .with_metadata("array_len", count.to_string())
            // "Sampled" is the claim that elements are missing, not just that the
            // list is short: a five-element array is shown whole.
            .with_metadata("sampled", bool_str(count > elements))
            .with_metadata("elements_shown", elements.to_string()),
        Shape::Scalar | Shape::Invalid => summary.with_metadata("records", count.to_string()),
    };
    summary = describe_error(summary, source, error);
    if summary.items.is_empty() {
        summary = summary.with_metadata("empty", "true");
    }
    summary
}

/// Record a syntax error as metadata — never as a failure.
///
/// The item list has already been built from whatever parsed, so this only adds
/// the diagnostic: which error, where by line, where by byte.
fn describe_error(
    summary: Summary,
    source: &Source,
    error: Option<(usize, &'static str)>,
) -> Summary {
    match error {
        None => summary,
        Some((at, msg)) => summary
            .with_metadata("json_error", msg)
            .with_metadata("json_error_line", source.line_of(at).to_string())
            .with_metadata("json_error_byte", at.to_string()),
    }
}

impl Shape {
    fn as_str(self) -> &'static str {
        match self {
            Shape::Object => "object",
            Shape::Array => "array",
            Shape::Scalar | Shape::Invalid => "jsonl",
        }
    }
}

fn bool_str(b: bool) -> &'static str {
    if b {
        "true"
    } else {
        "false"
    }
}

fn extension_of(source: &Source) -> String {
    source
        .path()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

// ---- items ----

/// One item for a top-level key: the key's text through the end of its value.
fn key_draft(span: Span, key: String, kind: Kind, size: usize, preview: String) -> Draft {
    let mut draft = Draft::new(ItemKind::Key, key_label(&key), span)
        .extra("type", kind.as_str())
        .extra("bytes", span.len().to_string());
    draft = match kind {
        Kind::Object => draft.extra("keys", size.to_string()),
        Kind::Array => draft.extra("items", size.to_string()),
        _ => draft.extra("value", preview),
    };
    draft
}

fn element_draft(index: usize, span: Span, kind: Kind, raw: &[u8]) -> Draft {
    // The value rides in `extras.value`, not in the label: the label is the
    // selector key, and `[3] 999` is not a thing anyone types. A container gets
    // no preview at all — see `preview`.
    Draft::new(ItemKind::Element, format!("[{index}]"), span)
        .extra("type", kind.as_str())
        .extra("bytes", span.len().to_string())
        .extra("value", preview(raw, kind))
}

/// A key's text, made safe for a line-oriented label.
///
/// A JSON key may contain newlines, tabs and escapes that decode to control
/// characters. The label is the selector key and is printed in the TSV outputs,
/// so a key must become one line; collapsing whitespace is the smallest change
/// that keeps the text recognisable.
fn key_label(key: &str) -> String {
    let collapsed = collapse(key);
    if collapsed.is_empty() {
        return "(empty key)".to_owned();
    }
    truncate(&collapsed, 80)
}

// ---- JSONL ----

/// A field of a JSONL record, as seen across the sampled records.
struct Field {
    key: String,
    /// Span of the key and its value in the first sampled record that had it, so
    /// `-x` returns a real occurrence rather than a synthesised position.
    span: Span,
    kind: Kind,
    preview: String,
    /// Sampled records that contain this key.
    records: usize,
}

fn summarize_jsonl(source: &Source, opts: &SummaryOptions) -> Summary {
    let bytes = source.raw_bytes();
    let mut fields: Vec<Field> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut records = 0usize;
    let mut truncated = false;
    let mut error: Option<(usize, &'static str)> = None;
    let mut oversized = 0usize;

    let mut base = 0usize;
    while base < bytes.len() {
        if base > UNBOUNDED_SCAN_BYTES {
            // Past the scan window: stop counting rather than walk a 1.6 GB
            // file. Everything below reports the count as a lower bound.
            truncated = true;
            break;
        }
        let end = bytes[base..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|off| base + off)
            .unwrap_or(bytes.len());
        let line = Line::new(bytes, base, end);
        base = end + 1;
        if line.is_blank() {
            continue;
        }
        records += 1;
        // Past the key sample, a record is counted and not decoded. Record
        // counting is the cheap half of the answer and stays exact.
        if records > RECORD_KEY_SAMPLE {
            continue;
        }
        if line.len() > MAX_RECORD_BYTES {
            oversized += 1;
            continue;
        }
        if let Err(e) = scan_record(bytes, &line, &mut fields, &mut index) {
            // The first defect is the one worth reporting: a file with one bad
            // record and forty thousand good ones has one defect, and naming
            // the last one would point at the wrong line.
            error.get_or_insert((e.at, e.msg));
        }
    }

    let sampled = records.min(RECORD_KEY_SAMPLE);
    // Fields are in first-seen order, which is file order, so the same
    // sequential widening that partitions an object's members also partitions a
    // record's fields: each span runs from its own line start to the separator
    // before the next field.
    let mut drafts: Vec<Draft> = fields
        .iter()
        .map(|field| {
            Draft::new(ItemKind::Key, key_label(&field.key), field.span)
                .extra("type", field.kind.as_str())
                .extra("bytes", field.span.len().to_string())
                .extra("in_records", format!("{}/{}", field.records, sampled))
                .extra("value", field.preview.clone())
        })
        .collect();
    widen_all(source, &mut drafts);
    let items: Vec<Item> = drafts
        .into_iter()
        .filter(|d| opts.wants_kind(d.kind))
        .map(|d| {
            let mut item = Item::new(d.kind, d.label, d.span);
            for (key, value) in d.extras {
                item = item.with_extra(key, value);
            }
            item.anchor(source);
            item
        })
        .collect();

    let union: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
    let mut summary = Summary::new(source, Json.name(), items)
        .with_metadata(
            "shape",
            if truncated { "jsonl-unbounded" } else { "jsonl" },
        )
        .with_metadata("valid_json", bool_str(error.is_none()))
        .with_metadata("records", records.to_string())
        .with_metadata("records_exact", bool_str(!truncated))
        .with_metadata("record_keys_sampled", sampled.to_string())
        .with_metadata("record_key_count", union.len().to_string());
    if !union.is_empty() {
        summary = summary.with_metadata("record_keys", truncate(&union.join(","), 400));
    }
    if oversized > 0 {
        summary = summary.with_metadata("oversized_records", oversized.to_string());
    }
    summary = describe_error(summary, source, error);
    if summary.items.is_empty() {
        summary = summary.with_metadata("empty", "true");
    }
    summary
}

/// Decode one JSONL record and fold its fields into the running union.
///
/// A record is any JSON value, not only an object: a file of newline-delimited
/// numbers is legal JSONL, and refusing it would call a well-formed file broken.
/// Only an object's members become fields.
fn scan_record(
    bytes: &[u8],
    line: &Line,
    fields: &mut Vec<Field>,
    index: &mut BTreeMap<String, usize>,
) -> PResult<()> {
    // The parser sees the file truncated at this line's end. Without the bound it
    // would read the *next* record as trailing data and call every JSONL file
    // malformed — which it did, until this line.
    let mut p = Parser::at(&bytes[..line.end.min(bytes.len())], line.start);
    p.ws();
    if p.peek() == Some(b'{') {
        p.object_members(0, &mut |m| {
            let key = m.key.0;
            match index.get(&key) {
                Some(&at) => fields[at].records += 1,
                None => {
                    index.insert(key.clone(), fields.len());
                    fields.push(Field {
                        key,
                        span: m.span,
                        kind: m.key.1,
                        preview: m.preview,
                        records: 1,
                    });
                }
            }
        })?;
    } else {
        p.skip_value(0)?;
    }
    match p.trailing_junk() {
        None => Ok(()),
        Some(at) => Err(Error {
            at,
            msg: "trailing characters after the record",
        }),
    }
}

/// One line of a JSONL file, with its content bounds.
struct Line {
    /// First byte of the line's content, after leading whitespace.
    start: usize,
    /// One past the last content byte, before trailing whitespace and `\r`.
    end: usize,
}

impl Line {
    fn new(bytes: &[u8], base: usize, end: usize) -> Line {
        let mut start = base;
        let mut stop = end;
        while start < stop && matches!(bytes[start], b' ' | b'\t') {
            start += 1;
        }
        while stop > start && matches!(bytes[stop - 1], b' ' | b'\t' | b'\r') {
            stop -= 1;
        }
        Line { start, end: stop }
    }

    fn is_blank(&self) -> bool {
        self.start >= self.end
    }

    fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }
}

// ---- parser ----

/// What a JSON value is. Only the top level of a value is recorded: a summary
/// answers "what kind of thing is this key" and nothing deeper.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Object,
    Array,
    String,
    Number,
    Bool,
    Null,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Object => "object",
            Kind::Array => "array",
            Kind::String => "string",
            Kind::Number => "number",
            Kind::Bool => "boolean",
            Kind::Null => "null",
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Error {
    at: usize,
    msg: &'static str,
}

type PResult<T> = Result<T, Error>;

/// A member of an object, as the parser hands it to its caller.
struct Member {
    key: (String, Kind),
    /// Key text through the end of the value.
    span: Span,
    /// Member count (object) or element count (array) for a container value.
    size: usize,
    preview: String,
}

impl Member {
    fn into_draft(self) -> Draft {
        key_draft(self.span, self.key.0, self.key.1, self.size, self.preview)
    }
}

/// A recursive-descent JSON parser whose product is byte spans.
///
/// Every method is bounded: nesting depth by [`MAX_DEPTH`], and the walk by the
/// input length, since each step advances. The parser never allocates a tree —
/// only the strings it is asked to decode.
struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(b: &'a [u8]) -> Parser<'a> {
        Parser { b, i: 0 }
    }

    fn at(b: &'a [u8], i: usize) -> Parser<'a> {
        Parser { b, i }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    /// Skip whitespace, and a leading BOM.
    ///
    /// A BOM is not part of the grammar but is common enough in files written on
    /// Windows that rejecting them would be pedantry.
    fn ws(&mut self) {
        if self.i == 0 && self.b.starts_with(&[0xef, 0xbb, 0xbf]) {
            self.i = 3;
        }
        while matches!(
            self.peek(),
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            self.i += 1;
        }
    }

    fn err(&self, msg: &'static str) -> Error {
        Error { at: self.i, msg }
    }

    /// Can a value begin here? Used only to tell "a scalar document" from
    /// "nothing at all".
    fn is_scalar_start(&self) -> bool {
        match self.peek() {
            Some(b'"') | Some(b'-') | Some(b't') | Some(b'f') | Some(b'n') => true,
            Some(c) => c.is_ascii_digit(),
            None => false,
        }
    }

    /// Is there real data after the document?
    fn trailing_junk(&mut self) -> Option<usize> {
        self.ws();
        (self.i < self.b.len()).then_some(self.i)
    }

    /// Parse an object's members, calling `emit` for each in file order.
    fn object_members(
        &mut self,
        depth: usize,
        emit: &mut dyn FnMut(Member),
    ) -> PResult<()> {
        if depth > MAX_DEPTH {
            return Err(self.err("nesting too deep"));
        }
        self.ws();
        if self.peek() != Some(b'{') {
            return Err(self.err("expected an object"));
        }
        self.i += 1;
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(());
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected a key"));
            }
            let key_start = self.i;
            let key_span = self.string_span()?;
            let key = decode(self.b, key_span);
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':'"));
            }
            self.i += 1;
            self.ws();
            let value_start = self.i;
            let (kind, size) = self.value_summary(depth)?;
            let value_end = self.i;
            let preview = preview(&self.b[value_start..value_end], kind);
            emit(Member {
                key: (key, kind),
                span: Span::new(key_start, value_end),
                size,
                preview,
            });
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
    }

    /// Parse an array's elements, calling `emit` with each element's index, span
    /// and kind.
    fn array_elements(
        &mut self,
        depth: usize,
        emit: &mut dyn FnMut(usize, Span, Kind),
    ) -> PResult<()> {
        if depth > MAX_DEPTH {
            return Err(self.err("nesting too deep"));
        }
        self.ws();
        if self.peek() != Some(b'[') {
            return Err(self.err("expected an array"));
        }
        self.i += 1;
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(());
        }
        let mut index = 0usize;
        loop {
            self.ws();
            let start = self.i;
            let (kind, _) = self.value_summary(depth)?;
            emit(index, Span::new(start, self.i), kind);
            index += 1;
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
    }

    /// Parse a value and report its kind, plus — for a container — how many
    /// members it has.
    fn value_summary(&mut self, depth: usize) -> PResult<(Kind, usize)> {
        self.ws();
        match self.peek() {
            Some(b'{') => {
                let mut size = 0usize;
                self.object_members(depth + 1, &mut |_| size += 1)?;
                Ok((Kind::Object, size))
            }
            Some(b'[') => {
                let mut size = 0usize;
                self.array_elements(depth + 1, &mut |_, _, _| size += 1)?;
                Ok((Kind::Array, size))
            }
            Some(b'"') => {
                self.string_span()?;
                Ok((Kind::String, 0))
            }
            Some(b't') => {
                self.literal(b"true")?;
                Ok((Kind::Bool, 0))
            }
            Some(b'f') => {
                self.literal(b"false")?;
                Ok((Kind::Bool, 0))
            }
            Some(b'n') => {
                self.literal(b"null")?;
                Ok((Kind::Null, 0))
            }
            Some(_) => {
                self.number()?;
                Ok((Kind::Number, 0))
            }
            None => Err(self.err("unexpected end of input")),
        }
    }

    /// Parse a whole value, discarding its contents.
    fn skip_value(&mut self, depth: usize) -> PResult<Span> {
        let start = self.i;
        self.value_summary(depth)?;
        Ok(Span::new(start, self.i))
    }

    fn literal(&mut self, word: &[u8]) -> PResult<()> {
        if self.b[self.i..].starts_with(word) {
            self.i += word.len();
            Ok(())
        } else {
            Err(self.err("invalid literal"))
        }
    }

    /// A JSON number, strictly: `01`, `+1`, `.5` and `1.` are all invalid JSON
    /// and are all reported as such rather than accepted as JavaScript.
    fn number(&mut self) -> PResult<Span> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(c) if c.is_ascii_digit() => {
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    self.i += 1;
                }
            }
            _ => return Err(self.err("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(self.err("invalid number"));
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return Err(self.err("invalid number"));
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        Ok(Span::new(start, self.i))
    }

    /// Consume a string, returning the span of its **contents**, quotes
    /// excluded.
    fn string_span(&mut self) -> PResult<Span> {
        if self.peek() != Some(b'"') {
            return Err(self.err("expected a string"));
        }
        self.i += 1;
        let start = self.i;
        loop {
            match self.peek() {
                None => return Err(self.err("unterminated string")),
                Some(b'"') => {
                    let end = self.i;
                    self.i += 1;
                    return Ok(Span::new(start, end));
                }
                Some(b'\\') => {
                    self.i += 1;
                    match self.peek() {
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.i += 1,
                        Some(b'u') => {
                            self.i += 1;
                            for _ in 0..4 {
                                if !matches!(self.peek(), Some(c) if c.is_ascii_hexdigit()) {
                                    return Err(self.err("invalid \\u escape"));
                                }
                                self.i += 1;
                            }
                        }
                        _ => return Err(self.err("invalid escape")),
                    }
                }
                // A raw control character is illegal in a JSON string. Reporting
                // it is the difference between "this file is malformed" and
                // silently accepting something no other JSON reader will take.
                Some(c) if c < 0x20 => return Err(self.err("control character in string")),
                Some(_) => self.i += 1,
            }
        }
    }
}

// ---- text helpers ----

/// Decode a JSON string body: the escapes, and `\uXXXX` with surrogate pairs
/// combined. A string with no escapes is returned as-is.
fn decode(bytes: &[u8], span: Span) -> String {
    let lo = span.start.min(bytes.len());
    let hi = span.end.min(bytes.len());
    let raw = &bytes[lo..hi];
    if !raw.contains(&b'\\') {
        return String::from_utf8_lossy(raw).into_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut pending_high: Option<u32> = None;
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] != b'\\' {
            // Copy one character at a time so the output stays valid UTF-8 even
            // for the lone continuation bytes `from_utf8_lossy` is there for.
            let len = utf8_len(raw[i]);
            let end = (i + len).min(raw.len());
            out.push_str(&String::from_utf8_lossy(&raw[i..end]));
            i = end;
            continue;
        }
        i += 1;
        let Some(&c) = raw.get(i) else { break };
        i += 1;
        let ch = match c {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let mut code = 0u32;
                let mut digits = 0;
                while digits < 4 {
                    let Some(&h) = raw.get(i) else { break };
                    let Some(d) = (h as char).to_digit(16) else { break };
                    code = code * 16 + d;
                    i += 1;
                    digits += 1;
                }
                // Surrogates: a lone high half waits for its partner, a lone low
                // half is dropped rather than emitted as a replacement.
                if (0xd800..0xdc00).contains(&code) {
                    pending_high = Some(code);
                    continue;
                }
                if (0xdc00..0xe000).contains(&code) {
                    if let Some(high) = pending_high.take() {
                        let combined = 0x1_0000 + ((high - 0xd800) << 10) + (code - 0xdc00);
                        out.push(char::from_u32(combined).unwrap_or('\u{fffd}'));
                    }
                    continue;
                }
                char::from_u32(code).unwrap_or('\u{fffd}')
            }
            _ => c as char,
        };
        out.push(ch);
    }
    out
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

/// A scalar value's text, collapsed to one line and truncated.
///
/// A container gets no preview: `{…}` is what a large object looks like
/// collapsed, and the first twenty bytes of one is the "useless blob" the issue
/// rules out. A scalar is short by construction and is exactly what a reader
/// wants beside its key or index.
fn preview(raw: &[u8], kind: Kind) -> String {
    match kind {
        Kind::Object | Kind::Array => String::new(),
        _ => truncate(&collapse(&String::from_utf8_lossy(raw)), PREVIEW_CHARS),
    }
}

// ---- detection ----

/// Prose/extension fallback: does this whole file look like one JSON document?
///
/// The check is a full parse of a bounded prefix, so a `true` answer is never a
/// guess: claiming a file as JSON means it *is* JSON. Only files up to
/// [`PROBE_MAX_BYTES`] are probed, because detection runs on every unrecognised
/// file and a probe that costs as much as the summary it enables is not worth
/// having. Extensions cover the corpus; this exists for `-` and for files with no
/// extension.
pub fn looks_like_json(source: &Source) -> bool {
    let bytes = source.raw_bytes();
    if bytes.is_empty() || bytes.len() > PROBE_MAX_BYTES {
        return false;
    }
    let mut p = Parser::new(bytes);
    p.ws();
    if !matches!(p.peek(), Some(b'{') | Some(b'[')) {
        return false;
    }
    p.skip_value(0).is_ok() && p.trailing_junk().is_none()
}

/// Largest file [`looks_like_json`] will parse.
const PROBE_MAX_BYTES: usize = 4 << 20;

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Summary {
        let source = Source::from_text(text);
        Json.summarize(&source, &SummaryOptions::default())
    }

    fn keys(summary: &Summary) -> Vec<String> {
        summary
            .items
            .iter()
            .filter(|i| i.kind == ItemKind::Key)
            .map(|i| i.label.clone())
            .collect()
    }

    fn meta(summary: &Summary, key: &str) -> String {
        summary.metadata.get(key).cloned().unwrap_or_default()
    }

    #[test]
    fn object_keys_are_one_item_each() {
        let s = run(r#"{"alpha": 1, "beta": "two", "gamma": null}"#);
        assert_eq!(keys(&s), vec!["alpha", "beta", "gamma"]);
        assert_eq!(meta(&s, "shape"), "object");
        assert_eq!(meta(&s, "valid_json"), "true");
        assert_eq!(meta(&s, "top_level_keys"), "3");
        assert_eq!(
            s.items[0].extras.get("type").map(String::as_str),
            Some("number")
        );
        assert_eq!(
            s.items[1].extras.get("value").map(String::as_str),
            Some("\"two\"")
        );
    }

    #[test]
    fn a_key_span_covers_its_value_and_extracts() {
        let text = "{\n  \"alpha\": {\n    \"inner\": 1\n  },\n  \"beta\": 2\n}\n";
        let source = Source::from_text(text);
        let s = Json.summarize(&source, &SummaryOptions::default());
        let alpha = s.items.iter().find(|i| i.label == "alpha").unwrap();
        // The span starts at the key's own indentation and ends past the comma
        // that separates it from the next member: an item owns its whole line
        // and the punctuation that follows it, so no bytes fall between items.
        assert_eq!(
            source.slice(alpha.span).trim_end(),
            "  \"alpha\": {\n    \"inner\": 1\n  },"
        );
        assert_eq!(alpha.extras.get("keys").map(String::as_str), Some("1"));
        let beta = s.items.iter().find(|i| i.label == "beta").unwrap();
        // The last member also absorbs the closing brace of its container, which
        // is the last thing in it, and `anchor` then absorbs the newline.
        assert_eq!(source.slice(beta.span), "  \"beta\": 2\n}\n");
    }

    #[test]
    fn nested_keys_are_not_reported() {
        let s = run(r#"{"outer": {"inner": 1, "also": 2}}"#);
        assert_eq!(keys(&s), vec!["outer"]);
    }

    #[test]
    fn a_large_array_is_sampled_not_enumerated() {
        let body: Vec<String> = (0..1_000).map(|i| format!("{i}")).collect();
        let s = run(&format!("[{}]", body.join(",")));
        assert_eq!(meta(&s, "shape"), "array");
        assert_eq!(meta(&s, "array_len"), "1000");
        assert_eq!(meta(&s, "sampled"), "true");
        assert_eq!(s.items.len(), HEAD_ELEMENTS + 1);
        let labels: Vec<&str> = s.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels[0], "[0]");
        assert_eq!(labels[HEAD_ELEMENTS - 1], "[4]");
        assert_eq!(labels[HEAD_ELEMENTS], "[999]");
        assert_eq!(
            s.items[HEAD_ELEMENTS].extras.get("value").map(String::as_str),
            Some("999")
        );
    }

    #[test]
    fn a_small_array_is_not_sampled() {
        let s = run("[1, 2, 3]");
        assert_eq!(meta(&s, "array_len"), "3");
        assert_eq!(meta(&s, "sampled"), "false");
        assert_eq!(s.items.len(), 3);
    }

    #[test]
    fn invalid_json_is_reported_not_raised() {
        let s = run("{\n  \"a\": 1,\n  \"b\": ,\n  \"c\": 3\n}\n");
        assert_eq!(meta(&s, "valid_json"), "false");
        assert_eq!(meta(&s, "json_error_line"), "3");
        assert_eq!(keys(&s), vec!["a"]);
    }

    #[test]
    fn deep_nesting_is_rejected_without_recursing_forever() {
        let mut text = String::new();
        for _ in 0..MAX_DEPTH + 50 {
            text.push('[');
        }
        for _ in 0..MAX_DEPTH + 50 {
            text.push(']');
        }
        let s = run(&text);
        assert_eq!(meta(&s, "valid_json"), "false");
        assert!(
            meta(&s, "json_error").contains("nesting"),
            "{}",
            meta(&s, "json_error")
        );
    }

    #[test]
    fn nesting_within_the_limit_parses() {
        let depth = MAX_DEPTH - 2;
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let s = run(&text);
        assert_eq!(meta(&s, "valid_json"), "true", "{:?}", s.metadata);
    }

    #[test]
    fn strings_with_escapes_decode() {
        let s = run(r#"{"a\"b": 1, "c\nd": 2, "e\u00e9": 3}"#);
        assert_eq!(keys(&s), vec!["a\"b", "c d", "eé"]);
    }

    #[test]
    fn surrogate_pairs_decode() {
        assert_eq!(decode(br#"\ud83d\ude00"#, Span::new(0, 12)), "😀");
        assert_eq!(decode(br#"\u00e9"#, Span::new(0, 6)), "é");
        assert_eq!(decode(br#"\ud83d"#, Span::new(0, 6)), "");
    }

    #[test]
    fn a_scalar_document_has_no_items() {
        let s = run("42\n");
        assert_eq!(meta(&s, "valid_json"), "true");
        assert_eq!(meta(&s, "empty"), "true");
        assert!(s.items.is_empty());
    }

    #[test]
    fn an_empty_document_is_invalid() {
        let s = run("  \n");
        assert_eq!(meta(&s, "valid_json"), "false");
        assert!(!meta(&s, "json_error").is_empty());
    }

    #[test]
    fn numbers_are_validated_strictly() {
        for bad in ["01", "+1", ".5", "1.", "1e", "-"] {
            let s = run(bad);
            assert_eq!(meta(&s, "valid_json"), "false", "{bad} must be invalid JSON");
        }
        for good in ["0", "-0", "1.5", "1e10", "-1.5E-3"] {
            let s = run(good);
            assert_eq!(meta(&s, "valid_json"), "true", "{good} must be valid JSON");
        }
    }

    #[test]
    fn several_top_level_values_switch_to_jsonl() {
        let s = run("{\"a\": 1}\n{\"a\": 2, \"b\": 3}\n");
        assert_eq!(meta(&s, "shape"), "jsonl");
        assert_eq!(meta(&s, "records"), "2");
        assert_eq!(keys(&s), vec!["a", "b"]);
    }

    #[test]
    fn jsonl_reports_the_union_of_keys_and_the_record_count() {
        let mut text = String::new();
        for i in 0..250 {
            text.push_str(&format!("{{\"id\": {i}, \"tag\": \"t{i}\"}}\n"));
        }
        let s = run(&text);
        assert_eq!(meta(&s, "shape"), "jsonl");
        assert_eq!(meta(&s, "records"), "250");
        assert_eq!(meta(&s, "record_keys"), "id,tag");
        assert_eq!(keys(&s), vec!["id", "tag"]);
        // `in_records` counts the sampled records that carry the field.
        assert_eq!(
            s.items[0].extras.get("in_records").map(String::as_str),
            Some("100/100")
        );
    }

    #[test]
    fn a_jsonl_field_span_points_at_a_real_occurrence() {
        let text = "{\"id\": 1}\n{\"id\": 2}\n";
        let source = Source::from_text(text);
        let s = Json.summarize(&source, &SummaryOptions::default());
        let id = s.items.iter().find(|i| i.label == "id").unwrap();
        // The first record's object, brace included: the field is the only thing
        // in it, so it owns the whole record rather than leaving `{` and `}`
        // belonging to nothing.
        assert_eq!(source.slice(id.span), "{\"id\": 1}\n");
        assert_eq!(id.first_line, 1);
    }

    #[test]
    fn a_jsonl_file_with_a_bad_record_is_reported_but_still_summarized() {
        let s = run("{\"id\": 1}\nnot json\n{\"id\": 3}\n");
        assert_eq!(meta(&s, "valid_json"), "false");
        assert_eq!(meta(&s, "json_error_line"), "2");
        assert_eq!(keys(&s), vec!["id"]);
        assert_eq!(meta(&s, "records"), "3");
    }

    #[test]
    fn a_bom_is_skipped() {
        let s = run("\u{feff}{\"a\": 1}");
        assert_eq!(meta(&s, "valid_json"), "true");
        assert_eq!(keys(&s), vec!["a"]);
    }

    /// **The 1.6 GB case.** A JSONL file past the scan window must stop early
    /// and say so, rather than walking gigabytes to answer.
    ///
    /// The test builds a file just over `UNBOUNDED_SCAN_BYTES` from records of
    /// known length, so the lower bound on `records` is predictable: the walk
    /// stops at the first line beginning past the window.
    #[test]
    fn an_oversized_jsonl_stops_scanning_and_says_so() {
        let record = "{\"i\": 1, \"msg\": \"a record of known length\"}\n";
        // Enough records to land just past the window.
        let count = UNBOUNDED_SCAN_BYTES / record.len() + 100;
        let text = record.repeat(count);
        let source = Source::from_text(&text);
        let s = Json.summarize(&source, &SummaryOptions::default());

        assert_eq!(meta(&s, "shape"), "jsonl-unbounded");
        assert_eq!(meta(&s, "records_exact"), "false");
        assert_eq!(meta(&s, "valid_json"), "true");
        assert_eq!(keys(&s), vec!["i", "msg"]);
        // A lower bound, and an honest one: past the window, not zero.
        let records: usize = meta(&s, "records").parse().unwrap();
        assert!(
            records > UNBOUNDED_SCAN_BYTES / record.len(),
            "the walk must get past the window's worth of records: {records}"
        );
        assert!(records < count, "the walk must stop early: {records} of {count}");
        // And no work proportional to the file: only the sampled fields exist.
        assert_eq!(s.items.len(), 2);
    }

    #[test]
    fn item_budget_caps_emission_but_not_the_count() {
        let body: Vec<String> = (0..ITEM_BUDGET + 50)
            .map(|i| format!("\"k{i}\": {i}"))
            .collect();
        let s = run(&format!("{{{}}}", body.join(",")));
        assert_eq!(meta(&s, "top_level_keys"), (ITEM_BUDGET + 50).to_string());
        assert_eq!(meta(&s, "keys_shown"), ITEM_BUDGET.to_string());
        assert_eq!(s.items.len(), ITEM_BUDGET);
    }

    #[test]
    fn labels_are_single_line_and_never_empty() {
        let s = run("{\"line\\nbreak\": 1, \"\": 2, \"tab\\there\": 3}");
        assert_eq!(keys(&s), vec!["line break", "(empty key)", "tab here"]);
        for item in &s.items {
            assert!(!item.label.contains('\n'));
            assert!(!item.label.contains('\t'));
        }
    }

    #[test]
    fn looks_like_json_is_precise() {
        let yes = |t: &str| looks_like_json(&Source::from_text(t));
        assert!(yes(r#"{"a": 1}"#));
        assert!(yes("[1, 2]"));
        assert!(!yes("plain prose"));
        assert!(!yes(r#"{"a": 1} trailing"#));
        assert!(!yes(""));
        assert!(!yes("[] []"));
    }

    #[test]
    fn hostile_input_never_panics() {
        let inputs: Vec<&[u8]> = vec![
            b"",
            b"{",
            b"}",
            b"[",
            b"{{{{{{{{{{",
            b"\"unterminated",
            b"{\"a\": }",
            b"{\"a\": 1",
            b"{\"a\" 1}",
            b"{\"a\": 1,}",
            b"[1,]",
            b"nul",
            b"truex",
            b"\xff\xfe\x00{[",
            b"{\"a\": \"\\q\"}",
            b"{\"a\": \"\\u12\"}",
        ];
        for input in inputs {
            let source = Source::from_text(&String::from_utf8_lossy(input));
            let s = Json.summarize(&source, &SummaryOptions::default());
            for item in &s.items {
                assert!(item.span.end <= source.byte_len());
            }
        }
    }
}
