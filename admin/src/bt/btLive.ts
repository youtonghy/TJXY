import { useEffect, useState } from 'react';

import { isRecord, validDate, validText, validUuid } from '../api/responseValidation';

/** Live progress of one torrent, pushed by `/Bt/Events` or `/Admin/Bt/Events`. */
export interface BtLiveTorrent {
  id: string;
  name: string;
  state: string;
  progress: number;
  downloadRate: number;
  uploadRate: number;
  completedBytes: number;
  totalSize: number;
  paused: boolean;
  quotaPaused: boolean;
  problem: string | null;
  /** Only in the administrator stream. */
  owners: number | null;
}

export interface BtLiveSnapshot {
  torrents: BtLiveTorrent[];
  downloadRate: number;
  uploadRate: number;
  at: string | null;
}

/** Opens the event stream; the response must be `text/event-stream`. */
export type BtLiveOpener = (signal: AbortSignal) => Promise<Response>;

const MAX_FRAME_CHARS = 2 * 1024 * 1024;
const RETRY_MIN_MS = 1_000;
const RETRY_MAX_MS = 30_000;
/** After this many failed attempts in a row the page falls back to polling. */
const FAILURES_BEFORE_FALLBACK = 3;

class LiveUnavailable extends Error {
  constructor(readonly permanent: boolean) {
    super('BT live updates unavailable');
  }
}

export function parseLiveSnapshot(value: unknown): BtLiveSnapshot {
  if (!isRecord(value)
    || !Array.isArray(value.Torrents)
    || !isCount(value.DownloadRate)
    || !isCount(value.UploadRate)
    || !(value.At === null || validDate(value.At))) {
    throw new LiveUnavailable(false);
  }
  return {
    torrents: value.Torrents.map(parseLiveTorrent),
    downloadRate: value.DownloadRate,
    uploadRate: value.UploadRate,
    at: value.At,
  };
}

function parseLiveTorrent(value: unknown): BtLiveTorrent {
  if (!isRecord(value)
    || !validUuid(value.Id)
    || !validText(value.Name, 512)
    || !validText(value.State, 32)
    || typeof value.Progress !== 'number' || value.Progress < 0 || value.Progress > 1
    || !isCount(value.DownloadRate)
    || !isCount(value.UploadRate)
    || !isCount(value.CompletedBytes)
    || !isCount(value.TotalSize)
    || typeof value.Paused !== 'boolean'
    || typeof value.QuotaPaused !== 'boolean'
    || !(value.Problem === null || validText(value.Problem, 64))
    || !(value.Owners === undefined || isCount(value.Owners))) {
    throw new LiveUnavailable(false);
  }
  return {
    id: value.Id,
    name: value.Name,
    state: value.State,
    progress: value.Progress,
    downloadRate: value.DownloadRate,
    uploadRate: value.UploadRate,
    completedBytes: value.CompletedBytes,
    totalSize: value.TotalSize,
    paused: value.Paused,
    quotaPaused: value.QuotaPaused,
    problem: value.Problem,
    owners: value.Owners ?? null,
  };
}

/** Reads `snapshot` events until the stream ends. Comments (keep-alives) are skipped. */
export async function readLiveStream(response: Response, onSnapshot: (snapshot: BtLiveSnapshot) => void): Promise<void> {
  if (!response.ok) throw new LiveUnavailable(response.status === 401 || response.status === 403 || response.status === 404);
  const type = response.headers.get('content-type')?.split(';')[0]?.trim().toLowerCase();
  if (type !== 'text/event-stream' || response.body === null) throw new LiveUnavailable(true);
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return;
    buffer = (buffer + decoder.decode(value, { stream: true })).replaceAll('\r\n', '\n');
    if (buffer.length > MAX_FRAME_CHARS) throw new LiveUnavailable(false);
    let boundary = buffer.indexOf('\n\n');
    while (boundary >= 0) {
      const frame = buffer.slice(0, boundary);
      buffer = buffer.slice(boundary + 2);
      const snapshot = parseFrame(frame);
      if (snapshot !== null) onSnapshot(snapshot);
      boundary = buffer.indexOf('\n\n');
    }
  }
}

function parseFrame(frame: string): BtLiveSnapshot | null {
  const lines = frame.split('\n').filter((line) => line.length > 0 && !line.startsWith(':'));
  if (lines.length === 0) return null;
  const event = lines.find((line) => line.startsWith('event:'))?.slice(6).trim();
  const data = lines.filter((line) => line.startsWith('data:')).map((line) => line.slice(5).trimStart()).join('\n');
  if (event !== 'snapshot') return null;
  let payload: unknown;
  try { payload = JSON.parse(data); } catch { throw new LiveUnavailable(false); }
  return parseLiveSnapshot(payload);
}

export interface BtLiveState {
  snapshot: BtLiveSnapshot | null;
  /** Whether the stream is connected. When `false`, pages poll instead. */
  connected: boolean;
}

/**
 * Follows a live event stream while the page is visible. Reconnects with exponential backoff
 * and reports `connected: false` while it cannot, so callers fall back to polling.
 */
export function useBtLive(open: BtLiveOpener | null): BtLiveState {
  const [state, setState] = useState<BtLiveState>({ snapshot: null, connected: false });

  useEffect(() => {
    if (open === null) return undefined;
    let stopped = false;
    let controller: AbortController | null = null;
    let timer: number | undefined;
    let failures = 0;
    // Read through a function: `stopped` changes while a connection is awaited.
    const isStopped = () => stopped;

    const schedule = (delay: number) => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => { void connect(); }, delay);
    };

    const connect = async () => {
      if (isStopped() || document.visibilityState === 'hidden') return;
      controller?.abort();
      const current = new AbortController();
      controller = current;
      try {
        const response = await open(current.signal);
        await readLiveStream(response, (snapshot) => {
          failures = 0;
          if (!isStopped()) setState({ snapshot, connected: true });
        });
        // The server closed the stream (restart, expired session): try again soon.
        if (!isStopped() && !current.signal.aborted) {
          setState((previous) => ({ ...previous, connected: false }));
          schedule(RETRY_MIN_MS);
        }
      } catch (error) {
        if (isStopped() || current.signal.aborted) return;
        failures += 1;
        if (failures >= FAILURES_BEFORE_FALLBACK || (error instanceof LiveUnavailable && error.permanent)) {
          setState((previous) => ({ ...previous, connected: false }));
        }
        if (error instanceof LiveUnavailable && error.permanent) return;
        schedule(Math.min(RETRY_MAX_MS, RETRY_MIN_MS * 2 ** (failures - 1)));
      }
    };

    const onVisibility = () => {
      if (document.visibilityState === 'hidden') {
        window.clearTimeout(timer);
        controller?.abort();
        controller = null;
        setState((previous) => ({ ...previous, connected: false }));
      } else if (controller === null) {
        failures = 0;
        void connect();
      }
    };

    document.addEventListener('visibilitychange', onVisibility);
    void connect();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      controller?.abort();
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [open]);

  return state;
}

/** Remaining download time in seconds, or `null` when it cannot be estimated. */
export function etaSeconds(totalSize: number, completedBytes: number, downloadRate: number): number | null {
  if (downloadRate <= 0 || totalSize <= 0 || completedBytes >= totalSize) return null;
  return Math.ceil((totalSize - completedBytes) / downloadRate);
}

function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}
