import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { PlayerPage } from './PlayerPage';
import { clearPlaybackInfoCache } from './playbackInfoCache';
import { resetStreamRoutesForTests } from '../api/streamRoutes';

const catalog = vi.hoisted(() => ({
  getItem: vi.fn(),
  togglePlayed: vi.fn(),
}));
const playback = vi.hoisted(() => ({
  getPlaybackInfo: vi.fn(),
  getSubtitleBlob: vi.fn(),
  issuePlaybackTicket: vi.fn(),
  reportPlaybackProgress: vi.fn(),
  revokePlaybackTicket: vi.fn(),
  startPlayback: vi.fn(),
  stopPlayback: vi.fn(),
}));
const auth = vi.hoisted(() => ({
  useClientAuth: vi.fn(() => ({
    user: { Id: 'user-1', Name: 'Admin' },
    isLoading: false,
  })),
}));

vi.mock('../api/catalogApi', () => catalog);
vi.mock('../api/playbackApi', () => playback);
vi.mock('../auth/ClientAuthContext', () => auth);

beforeEach(() => {
  vi.clearAllMocks();
  clearPlaybackInfoCache();
  window.localStorage.clear();
  resetStreamRoutesForTests();
  playback.getPlaybackInfo.mockResolvedValue({ PlaySessionId: 'session-1', MediaSources: [] });
  Object.defineProperty(globalThis.crypto, 'randomUUID', {
    configurable: true,
    value: vi.fn(() => 'session-2'),
  });
  playback.getSubtitleBlob.mockResolvedValue(new Blob(['WEBVTT']));
  playback.revokePlaybackTicket.mockResolvedValue(undefined);
  playback.startPlayback.mockResolvedValue(undefined);
  playback.reportPlaybackProgress.mockResolvedValue(undefined);
  playback.stopPlayback.mockResolvedValue(undefined);
  catalog.togglePlayed.mockResolvedValue(undefined);
  Object.defineProperty(URL, 'createObjectURL', {
    configurable: true,
    value: vi.fn(() => 'blob:subtitle'),
  });
  Object.defineProperty(URL, 'revokeObjectURL', {
    configurable: true,
    value: vi.fn(),
  });
});

function renderPlayer(initialEntry = '/app/play/movie-1') {
  return render(
    <MemoryRouter initialEntries={[initialEntry]}>
      <Routes>
        <Route element={<PlayerPage />} path="/app/play/:id" />
      </Routes>
    </MemoryRouter>,
  );
}

it('shows a neutral no-source state and cancels the speculative playback request', async () => {
  catalog.getItem.mockResolvedValue({
    Id: 'movie-1',
    Name: 'Arrival',
    Type: 'Movie',
    HasMediaSources: false,
  });
  playback.getPlaybackInfo.mockReturnValue(new Promise(() => undefined));

  renderPlayer();

  expect(await screen.findByText('No video source available')).toBeInTheDocument();
  expect(screen.queryByText(/demo/i)).not.toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Back to details' })).toHaveAttribute('href', '/app/items/movie-1');
  expect(document.querySelector('video')).toBeNull();
  const requestSignal = playback.getPlaybackInfo.mock.calls[0]?.[1] as AbortSignal | undefined;
  expect(requestSignal?.aborted).toBe(true);
  expect(playback.issuePlaybackTicket).not.toHaveBeenCalled();
});

it('requests the item and playback info concurrently', async () => {
  let resolveItem!: (value: unknown) => void;
  catalog.getItem.mockReturnValue(new Promise((resolve) => { resolveItem = resolve; }));
  playback.getPlaybackInfo.mockResolvedValue({
    PlaySessionId: 'session-1',
    MediaSources: [{
      Id: 'source-1080',
      Container: 'mp4',
      IsDefault: true,
      SupportsDirectPlay: true,
      DirectStreamUrl: '/Videos/movie-1/stream',
      MediaStreams: [{ Type: 'Video', Codec: 'h264' }],
    }],
  });
  playback.issuePlaybackTicket.mockResolvedValue({ Id: 'ticket-1080', StreamUrl: '/stream/1080' });

  renderPlayer();

  await waitFor(() => { expect(playback.getPlaybackInfo).toHaveBeenCalledWith('movie-1', expect.any(AbortSignal)); });
  expect(catalog.getItem).toHaveBeenCalledWith('movie-1');
  expect(playback.issuePlaybackTicket).not.toHaveBeenCalled();
  resolveItem({ Id: 'movie-1', Name: 'Arrival', Type: 'Movie', HasMediaSources: true });

  expect(await screen.findByLabelText('Playing Arrival')).toHaveAttribute('src', 'http://localhost:3000/stream/1080');
  expect(playback.getPlaybackInfo).toHaveBeenCalledTimes(1);
});

it('keeps library context on the back-to-details link', async () => {
  catalog.getItem.mockResolvedValue({
    Id: 'movie-1',
    Name: 'Arrival',
    Type: 'Movie',
    HasMediaSources: false,
  });

  renderPlayer('/app/play/movie-1?libraryId=library-1');

  expect(await screen.findByRole('link', { name: 'Back to details' }))
    .toHaveAttribute('href', '/app/items/movie-1?libraryId=library-1');
});

it('switches sources, loads subtitles, and reports the playback lifecycle', async () => {
  const user = userEvent.setup();
  catalog.getItem.mockResolvedValue({
    Id: 'movie-1',
    Name: 'Arrival',
    Type: 'Movie',
    HasMediaSources: true,
    UserData: { PlaybackPositionTicks: 20_000_000 },
  });
  playback.getPlaybackInfo.mockResolvedValue({
    PlaySessionId: 'session-1',
    MediaSources: [
      {
        Id: 'source-1080',
        Name: '1080p',
        Container: 'mp4',
        IsDefault: true,
        SupportsDirectPlay: true,
        DirectStreamUrl: '/Videos/movie-1/stream',
        MediaStreams: [
          { Type: 'Video', Codec: 'h264', Width: 1920, Height: 1080 },
          { Type: 'Subtitle', Language: 'zh-CN', Index: 0, IsExternal: true, IsDefault: true, DeliveryUrl: '/Videos/movie-1/source-1080/Subtitles/0/Stream.vtt' },
          { Type: 'Subtitle', Language: 'en', Index: 1, IsExternal: true, DeliveryUrl: '/Videos/movie-1/source-1080/Subtitles/1/Stream.vtt' },
        ],
      },
      {
        Id: 'source-720',
        Name: '720p',
        Container: 'mp4',
        SupportsDirectPlay: true,
        DirectStreamUrl: '/Videos/movie-1/stream',
        MediaStreams: [{ Type: 'Video', Codec: 'h264', Width: 1280, Height: 720 }],
      },
    ],
  });
  playback.issuePlaybackTicket
    .mockResolvedValueOnce({ Id: 'ticket-1080', StreamUrl: '/stream/1080' })
    .mockResolvedValueOnce({ Id: 'ticket-720', StreamUrl: '/stream/720' });

  renderPlayer();

  const video = await screen.findByLabelText('Playing Arrival');
  expect(video).toHaveAttribute('src', 'http://localhost:3000/stream/1080');
  expect(video).toHaveAttribute('autoplay');
  expect(playback.getSubtitleBlob).toHaveBeenCalledTimes(2);

  Object.defineProperty(video, 'currentTime', { configurable: true, writable: true, value: 2 });
  fireEvent.play(video);
  expect(playback.startPlayback).toHaveBeenCalledWith({
    itemId: 'movie-1',
    mediaSourceId: 'source-1080',
    playSessionId: 'session-1',
    positionTicks: 20_000_000,
  });
  Object.defineProperty(video, 'currentTime', { configurable: true, writable: true, value: 18 });
  fireEvent.timeUpdate(video);
  expect(playback.reportPlaybackProgress).toHaveBeenCalledWith({
    itemId: 'movie-1',
    mediaSourceId: 'source-1080',
    playSessionId: 'session-1',
    positionTicks: 180_000_000,
  });

  await user.click(screen.getByRole('button', { name: /Video source/ }));
  await user.click(await screen.findByRole('option', { name: /720p/ }));
  expect(await screen.findByLabelText('Playing Arrival')).toHaveAttribute('src', 'http://localhost:3000/stream/720');
  expect(playback.issuePlaybackTicket).toHaveBeenNthCalledWith(
    2,
    'movie-1',
    'source-720',
    'session-2',
  );
  expect(playback.revokePlaybackTicket).toHaveBeenCalledWith('ticket-1080');

  fireEvent.loadedMetadata(screen.getByLabelText('Playing Arrival'));
  fireEvent.play(screen.getByLabelText('Playing Arrival'));
  expect(playback.startPlayback).toHaveBeenLastCalledWith({
    itemId: 'movie-1',
    mediaSourceId: 'source-720',
    playSessionId: 'session-2',
    positionTicks: 180_000_000,
  });

  fireEvent.ended(screen.getByLabelText('Playing Arrival'));
  expect(playback.stopPlayback).toHaveBeenCalled();
  expect(catalog.togglePlayed).toHaveBeenCalledWith('user-1', 'movie-1', true);
});

it('stops an active session with keepalive when the player leaves the page', async () => {
  catalog.getItem.mockResolvedValue({
    Id: 'movie-1',
    Name: 'Arrival',
    Type: 'Movie',
    HasMediaSources: true,
  });
  playback.getPlaybackInfo.mockResolvedValue({
    PlaySessionId: 'session-1',
    MediaSources: [{
      Id: 'source-1080',
      Container: 'mp4',
      IsDefault: true,
      SupportsDirectPlay: true,
      DirectStreamUrl: '/Videos/movie-1/stream',
      MediaStreams: [{ Type: 'Video', Codec: 'h264' }],
    }],
  });
  playback.issuePlaybackTicket.mockResolvedValue({
    Id: 'ticket-1080',
    StreamUrl: '/stream/1080',
  });

  const rendered = renderPlayer();
  const video = await screen.findByLabelText('Playing Arrival');
  Object.defineProperty(video, 'currentTime', {
    configurable: true,
    writable: true,
    value: 7,
  });
  fireEvent.play(video);

  window.dispatchEvent(new Event('pagehide'));

  expect(playback.stopPlayback).toHaveBeenCalledWith({
    itemId: 'movie-1',
    mediaSourceId: 'source-1080',
    playSessionId: 'session-1',
    positionTicks: 70_000_000,
  }, { keepalive: true });
  rendered.unmount();
  expect(playback.stopPlayback).toHaveBeenCalledTimes(1);
});

it('fails over from an unplayable alternate route to the current address', async () => {
  const fast = 'https://fast.example.com';
  vi.stubGlobal('fetch', vi.fn((input: RequestInfo | URL) => {
    const url = new URL(input instanceof Request ? input.url : input.toString());
    if (url.pathname === '/System/StreamAddresses') {
      return Promise.resolve(new Response(JSON.stringify({ Addresses: [{ Name: 'Fast', Url: fast }] }), {
        headers: { 'Content-Type': 'application/json' },
      }));
    }
    const delay = url.origin === fast ? 1 : 40;
    return new Promise<Response>((resolve) => { setTimeout(() => { resolve(new Response('TJXY Server')); }, delay); });
  }));
  catalog.getItem.mockResolvedValue({ Id: 'movie-1', Name: 'Arrival', Type: 'Movie', HasMediaSources: true });
  playback.getPlaybackInfo.mockResolvedValue({
    PlaySessionId: 'session-1',
    MediaSources: [{
      Id: 'source-1080',
      Container: 'mp4',
      IsDefault: true,
      SupportsDirectPlay: true,
      DirectStreamUrl: '/Videos/movie-1/stream',
      MediaStreams: [{ Type: 'Video', Codec: 'h264' }],
    }],
  });
  playback.issuePlaybackTicket.mockResolvedValue({ Id: 'ticket-1080', StreamUrl: '/stream/1080' });

  try {
    renderPlayer();

    const video = await screen.findByLabelText('Playing Arrival');
    expect(video).toHaveAttribute('src', `${fast}/stream/1080`);
    expect(screen.getByRole('button', { name: 'Measure routes again' })).toBeInTheDocument();
    fireEvent.error(video);

    await waitFor(() => {
      expect(screen.getByLabelText('Playing Arrival')).toHaveAttribute('src', 'http://localhost:3000/stream/1080');
    });
    expect(screen.queryByText('Source error')).not.toBeInTheDocument();
  } finally {
    vi.unstubAllGlobals();
  }
});

describe('route watchdog', () => {
  const fast = 'https://fast.example.com';
  const current = 'http://localhost:3000';

  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    // An earlier measurement lets playback start on the alternate route at once.
    window.localStorage.setItem('tjxy.streamRoute.probe', JSON.stringify({
      apiBase: current,
      measuredAt: Date.now(),
      routes: [
        { origin: current, current: true, status: 'ok', latencyMs: 40 },
        { origin: fast, name: 'Fast', current: false, status: 'ok', latencyMs: 1 },
      ],
    }));
    vi.stubGlobal('fetch', vi.fn(() => Promise.resolve(new Response(
      JSON.stringify({ Addresses: [{ Name: 'Fast', Url: fast }] }),
      { headers: { 'Content-Type': 'application/json' } },
    ))));
    catalog.getItem.mockResolvedValue({ Id: 'movie-1', Name: 'Arrival', Type: 'Movie', HasMediaSources: true });
    playback.getPlaybackInfo.mockResolvedValue({
      PlaySessionId: 'session-1',
      MediaSources: [{
        Id: 'source-1080',
        Container: 'mp4',
        IsDefault: true,
        SupportsDirectPlay: true,
        DirectStreamUrl: '/Videos/movie-1/stream',
        MediaStreams: [{ Type: 'Video', Codec: 'h264' }],
      }],
    });
    playback.issuePlaybackTicket.mockResolvedValue({ Id: 'ticket-1080', StreamUrl: '/stream/1080' });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  async function startOnFastRoute() {
    renderPlayer();
    const video = await screen.findByLabelText('Playing Arrival');
    expect(video).toHaveAttribute('src', `${fast}/stream/1080`);
    return video;
  }

  it('leaves an alternate route that never starts and stays on the current address', async () => {
    await startOnFastRoute();
    act(() => { vi.advanceTimersByTime(6000); });
    await waitFor(() => {
      expect(screen.getByLabelText('Playing Arrival')).toHaveAttribute('src', `${current}/stream/1080`);
    });

    // The current address is the last resort and is never timed out.
    act(() => { vi.advanceTimersByTime(30_000); });
    expect(screen.getByLabelText('Playing Arrival')).toHaveAttribute('src', `${current}/stream/1080`);
    expect(screen.queryByText('Source error')).not.toBeInTheDocument();
  });

  it('leaves an alternate route that keeps buffering after it started', async () => {
    const video = await startOnFastRoute();
    Object.defineProperty(video, 'play', { configurable: true, value: vi.fn(() => Promise.resolve()) });
    fireEvent.canPlay(video);
    act(() => { vi.advanceTimersByTime(8000); });
    expect(video).toHaveAttribute('src', `${fast}/stream/1080`);

    fireEvent.waiting(video);
    act(() => { vi.advanceTimersByTime(9000); });
    fireEvent.waiting(video);
    expect(video).toHaveAttribute('src', `${fast}/stream/1080`);
    act(() => { vi.advanceTimersByTime(1000); });
    await waitFor(() => {
      expect(screen.getByLabelText('Playing Arrival')).toHaveAttribute('src', `${current}/stream/1080`);
    });
  });

  it('keeps a manually chosen route', async () => {
    window.localStorage.setItem('tjxy.streamRoute.preference', JSON.stringify({ mode: 'manual', origin: fast }));
    resetStreamRoutesForTests();
    await startOnFastRoute();
    act(() => { vi.advanceTimersByTime(20_000); });
    expect(screen.getByLabelText('Playing Arrival')).toHaveAttribute('src', `${fast}/stream/1080`);
  });
});
