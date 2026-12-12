/**
 * The JSX children problem, which is the reason `.tsx` is harder than `.ts`.
 *
 * A naive masker reads the children of an element as code, so an apostrophe in
 * prose opens a string literal, `a < b` in prose opens an element, and `//` in
 * prose starts a comment. Every one of those would corrupt the rest of the
 * file. The items below must all be found, and nothing inside the markup may
 * produce one.
 */
import { useState } from 'react';

export interface Props {
  title: string;
  items: string[];
}

export function Panel({ title, items }: Props) {
  const [open, setOpen] = useState<boolean>(true);

  return (
    <section className="panel">
      <header onClick={() => setOpen(!open)}>
        <h2>{title}</h2>
        <span>Don't panic — it's only text // not a comment</span>
      </header>
      {open && (
        <ul>
          {items.map((item) => (
            <li key={item}>{item}</li>
          ))}
        </ul>
      )}
      <p>Comparison: a &lt; b &amp;&amp; c &gt; d</p>
      <button type="button" onClick={() => setOpen(false)}>
        Close &amp; dismiss
      </button>
    </section>
  );
}

export const Wrapper = () => (
  <>
    <Panel title="one" items={['a']} />
    <Panel title="two" items={[]} />
  </>
);

export function afterTheMarkup(): number {
  return 42;
}
