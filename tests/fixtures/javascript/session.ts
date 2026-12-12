/**
 * Agent session transport.
 *
 * Exercises every declaration shape the summarizer claims: the import block,
 * interfaces, a type alias, an enum, a const, a class with methods and
 * accessors, a namespace, an ambient `declare`, re-exports, and a function.
 */
import { createServer } from 'node:http';
import path from 'node:path';
import './side-effects.js';

export interface SessionConfig {
  root: string;
  maxDepth?: number;
  handler: (req: Request) => Promise<Response>;
}

/** A session that has been started but not yet closed. */
export interface ActiveSession extends SessionConfig {
  id: string;
  startedAt: number;
}

type Result<T> = { ok: true; value: T } | { ok: false; error: string };

export enum Phase {
  Idle = 'idle',
  Running = 'running',
  Failed = 'failed',
}

const DEFAULT_TIMEOUT = 30_000;
let sessionCount = 0;

/**
 * Open a session. The returned handle owns the socket and must be closed.
 */
export async function openSession(cfg: SessionConfig): Promise<ActiveSession> {
  sessionCount += 1;
  const id = `s-${sessionCount}`;
  // A nested arrow function is deliberately not a top-level item: it is part of
  // the function it lives in.
  const normalize = (p: string) => path.resolve(cfg.root, p);
  return { ...cfg, id, startedAt: Date.now(), root: normalize(cfg.root) };
}

export function closeSession(session: ActiveSession): void {
  sessionCount -= 1;
}

export class SessionPool {
  private readonly active = new Map<string, ActiveSession>();
  static readonly limit = 16;

  constructor(private readonly cfg: SessionConfig) {}

  async acquire(): Promise<ActiveSession> {
    const session = await openSession(this.cfg);
    this.active.set(session.id, session);
    return session;
  }

  release(session: ActiveSession): void {
    this.active.delete(session.id);
    closeSession(session);
  }

  get size(): number {
    return this.active.size;
  }

  static create(cfg: SessionConfig): SessionPool {
    return new SessionPool(cfg);
  }

  #internal(): void {}
}

export namespace Diagnostics {
  export const enabled = false;

  export function record(event: string): void {
    if (enabled) {
      void event;
    }
  }
}

declare global {
  interface Window {
    agentSession?: ActiveSession;
  }
}

export * from './transport-errors.js';
export { createServer, Phase as SessionPhase };

export default function attach(): void {}
