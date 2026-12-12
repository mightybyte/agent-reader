/**
 * The masking hazards, one per block.
 *
 * Everything in this file is a case where a naive scanner reports a
 * declaration that does not exist, or misses one that does. The summarizer's
 * expected outline is asserted in `tests/javascript.rs`; this file is the
 * input, and every comment here says which rule it pins.
 */

// `interface` in a line comment must not become an item.
// function fakeFromLineComment() {}

/*
 * interface FakeFromBlockComment {
 *   nope: string;
 * }
 */

export const lineComment = 'export interface NotAnInterface {}';

export const blockComment = 'function notAFunction() {}';

// A template literal holds prose, but its substitution is real code.
export const banner = `interface Fake ${'nested' /* not a declaration */} type AlsoFake`;

// Three levels of nesting: legal, and common in code generators.
export const nested = `one ${`two ${`three`}`}`;

// A regex after an operator is a literal; `/` between identifiers is division.
export const matcher = /function\s+fake\s*\(/g;
export const ratio = 10 / 2;

// A quote inside a regex character class must not open a string literal.
export const quotey = /['"]/;

// JSX is absent from this file on purpose: it lives in `component.tsx` so that
// a `.ts` file cannot be blamed for a `.tsx` result.

export function realAfterTheNoise(): void {}
