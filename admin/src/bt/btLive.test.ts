import { act, renderHook, waitFor } from '@testing-library/react';

import { etaSeconds, readLiveStream, useBtLive, type BtLiveSnapshot } from './btLive';

const ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11';

function payload(progress: number) {
  return {
    Torrents: [{
      Id: ID, Name: 'Show', State: 'Downloading', Progress: progress, DownloadRate: 2048, UploadRate: 0,
      CompletedBytes: Math.round(progress * 100), TotalSize: 100, Paused: false, QuotaPaused: false, Problem: null,
    }],
    DownloadRate: 2048,
    UploadRate: 0,
    At: '2026-12-05T10:00:00Z',
  };
}

/** A streaming response whose chunks are pushed by the test. */
function streamResponse(status = 200, type = 'text/event-stream') {
  let controller!: ReadableStreamDefaultController<Uint8Array>;
  const body = new ReadableStream<Uint8Array>({ start(next) { controller = next; } });
  const encoder = new TextEncoder();
  return {
    response: new Response(body, { status, headers: { 'Content-Type': type } }),
    push: (text: string) => { controller.enqueue(encoder.encode(text)); },
    close: () => { controller.close(); },
  };
}

it('reads snapshot frames split across chunks and skips keep-alives', async () => {
  const { response, push, close } = streamResponse();
  const seen: BtLiveSnapshot[] = [];
  const reading = readLiveStream(response, (snapshot) => { seen.push(snapshot); });
  const frame = `event: snapshot\r\ndata: ${JSON.stringify(payload(0.25))}\r\n\r\n`;
  push(frame.slice(0, 20));
  push(frame.slice(20));
  push(': keep-alive\n\n');
  push(`event: snapshot\ndata: ${JSON.stringify(payload(0.5))}\n\n`);
  close();
  await reading;
  expect(seen.map((snapshot) => snapshot.torrents[0]?.progress)).toEqual([0.25, 0.5]);
  expect(seen[0]?.torrents[0]).toMatchObject({ id: ID, completedBytes: 25, owners: null });
});

it('rejects malformed frames and non-stream responses', async () => {
  const { response, push, close } = streamResponse();
  const reading = readLiveStream(response, () => undefined);
  push('event: snapshot\ndata: {"Torrents":"nope"}\n\n');
  close();
  await expect(reading).rejects.toThrow();
  await expect(readLiveStream(new Response('{}', { headers: { 'Content-Type': 'application/json' } }), () => undefined)).rejects.toThrow();
});

it('connects, follows snapshots and reports a lost stream', async () => {
  const stream = streamResponse();
  const open = vi.fn().mockResolvedValue(stream.response);
  const { result, unmount } = renderHook(() => useBtLive(open));
  expect(result.current.connected).toBe(false);
  act(() => { stream.push(`event: snapshot\ndata: ${JSON.stringify(payload(0.4))}\n\n`); });
  await waitFor(() => { expect(result.current.connected).toBe(true); });
  expect(result.current.snapshot?.torrents[0]?.progress).toBe(0.4);
  act(() => { stream.close(); });
  await waitFor(() => { expect(result.current.connected).toBe(false); });
  unmount();
  const signal = (open.mock.calls[0] as [AbortSignal])[0];
  expect(signal.aborted).toBe(true);
});

it('stops trying when the stream is refused and does nothing without an opener', async () => {
  const open = vi.fn().mockResolvedValue(new Response(null, { status: 403 }));
  const { result } = renderHook(() => useBtLive(open));
  await waitFor(() => { expect(open).toHaveBeenCalledTimes(1); });
  expect(result.current).toEqual({ snapshot: null, connected: false });
  const idle = renderHook(() => useBtLive(null));
  expect(idle.result.current.connected).toBe(false);
});

it('estimates the remaining time only while bytes are flowing', () => {
  expect(etaSeconds(1000, 400, 100)).toBe(6);
  expect(etaSeconds(1000, 400, 0)).toBeNull();
  expect(etaSeconds(1000, 1000, 100)).toBeNull();
  expect(etaSeconds(0, 0, 100)).toBeNull();
});
