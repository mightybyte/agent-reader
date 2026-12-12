// Declaration merging: the same interface name declared three times.
//
// TypeScript merges these into one type, but a reader navigating the file wants
// all three spans — that is the difference between "this interface has four
// members" and "here are the three places it is extended". Reporting only the
// first (or collapsing them into one item covering the whole file) loses
// exactly the information merging exists to express.

export interface Options {
  root: string;
}

export interface Options {
  depth: number;
}

export interface Options {
  follow?: boolean;
}

// The same thing for a namespace, which merges the same way.
export namespace Registry {
  export const first = 1;
}

export namespace Registry {
  export const second = 2;
}

// And for a function overload set, where every signature is a separate span.
export function parse(input: string): number;
export function parse(input: Buffer): number;
export function parse(input: string | Buffer): number {
  return typeof input === 'string' ? input.length : input.byteLength;
}
