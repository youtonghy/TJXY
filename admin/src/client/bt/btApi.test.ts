import { clientFetch } from '../api/clientApi';
import {
  BtApiError,
  addBtTorrent,
  createBtFolder,
  deleteBtNodes,
  getBtSpace,
  getBtTraffic,
  issueBtDownload,
  listBtDrive,
  retryBtTorrent,
  updateBtNode,
  withLive,
  getBtTorrentFiles,
  getBtQuota,
  issueBtStream,
  listBtTorrents,
  removeBtTorrent,
  saveBtPosition,
} from './btApi';

vi.mock('../api/clientApi', async (importOriginal) => {
  const original = await importOriginal<typeof import('../api/clientApi')>();
  return { ...original, clientFetch: vi.fn() };
});

const fetchMock = vi.mocked(clientFetch);
const TORRENT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11';
const FILE_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12';

const torrent = {
  Id: TORRENT_ID,
  Name: 'Some Show',
  State: 'Completed',
  Problem: null,
  Progress: 1,
  DownloadRate: 0,
  UploadRate: 0,
  CompletedBytes: 10,
  TotalSize: 10,
  CreatedAt: '2026-12-03T01:00:00Z',
  CompletedAt: '2026-12-03T02:00:00Z',
  Paused: false,
  QuotaPaused: false,
  OverQuota: false,
  Detached: false,
};

function json(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
}

beforeEach(() => {
  fetchMock.mockReset();
});

it('maps torrents and files strictly', async () => {
  fetchMock
    .mockResolvedValueOnce(json(200, { Items: [torrent] }))
    .mockResolvedValueOnce(json(200, {
      Torrent: torrent,
      Items: [{
        Id: FILE_ID,
        Path: 'Some Show/e01.mp4',
        Size: 10,
        MediaKind: 'Video',
        Completed: 10,
        Available: 10,
        Playable: true,
        Position: { PositionTicks: 50, DurationTicks: 100, Played: false, UpdatedAt: '2026-12-03T03:00:00Z' },
      }],
    }))
    .mockResolvedValueOnce(json(200, { Items: [{ ...torrent, State: 'Unknown' }] }));

  await expect(listBtTorrents()).resolves.toEqual([expect.objectContaining({ id: TORRENT_ID, state: 'Completed' })]);
  await expect(getBtTorrentFiles(TORRENT_ID)).resolves.toMatchObject({
    files: [{ id: FILE_ID, path: 'Some Show/e01.mp4', mediaKind: 'Video', playable: true, position: { positionTicks: 50, durationTicks: 100, played: false } }],
  });
  await expect(listBtTorrents()).rejects.toMatchObject({ kind: 'invalid-response' });
  expect(fetchMock).toHaveBeenNthCalledWith(2, `/Bt/Torrents/${TORRENT_ID}/Files`, {});
});

it('sends magnet links and surfaces the server error code', async () => {
  fetchMock
    .mockResolvedValueOnce(json(200, { Torrent: torrent, Duplicate: true }))
    .mockResolvedValueOnce(json(409, { Code: 'InLibrary' }));

  await expect(addBtTorrent({ magnetUri: ' magnet:?xt=urn:btih:abc ' })).resolves.toMatchObject({ duplicate: true });
  expect(fetchMock).toHaveBeenNthCalledWith(1, '/Bt/Torrents', {
    method: 'POST',
    body: JSON.stringify({ MagnetUri: 'magnet:?xt=urn:btih:abc' }),
  });
  const failure = addBtTorrent({ magnetUri: 'magnet:?xt=urn:btih:abc' });
  await expect(failure).rejects.toBeInstanceOf(BtApiError);
  await expect(failure).rejects.toMatchObject({ status: 409, code: 'InLibrary' });
  await expect(addBtTorrent({ magnetUri: 'https://example.com/x.torrent' })).rejects.toMatchObject({ code: 'InvalidTorrent' });
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

it('encodes torrent files and refuses oversized ones before upload', async () => {
  fetchMock.mockResolvedValueOnce(json(201, { Torrent: { ...torrent, State: 'Downloading' }, Duplicate: false }));
  const file = new File([new Uint8Array([100, 101])], 'a.torrent');
  await addBtTorrent({ torrentFile: file });
  expect(fetchMock).toHaveBeenCalledWith('/Bt/Torrents', { method: 'POST', body: JSON.stringify({ TorrentFile: 'ZGU=' }) });

  const huge = new File([new Uint8Array(2 * 1024 * 1024 + 1)], 'huge.torrent');
  await expect(addBtTorrent({ torrentFile: huge })).rejects.toMatchObject({ code: 'InvalidTorrent' });
  expect(fetchMock).toHaveBeenCalledTimes(1);
});

it('returns an absolute ticket URL only for the requested file', async () => {
  fetchMock
    .mockResolvedValueOnce(json(200, { StreamUrl: `/Bt/Files/${FILE_ID}/stream?PlaybackTicket=abc`, ExpiresAt: '2026-12-03T08:00:00Z', SequentialDownload: true }))
    .mockResolvedValueOnce(json(200, { StreamUrl: 'https://evil.example/x', ExpiresAt: '2026-12-03T08:00:00Z' }));

  await expect(issueBtStream(FILE_ID)).resolves.toEqual({
    url: `${window.location.origin}/Bt/Files/${FILE_ID}/stream?PlaybackTicket=abc`,
    sequentialDownload: true,
  });
  await expect(issueBtStream(FILE_ID)).rejects.toMatchObject({ kind: 'invalid-response' });
});

it('reads the quota and saves positions in whole ticks', async () => {
  fetchMock
    .mockResolvedValueOnce(json(200, {
      QuotaBytes: 100, MaxActive: null, UsedBytes: 40, Active: 1, Torrents: 2,
      TrafficQuotaBytes: 500, TrafficUsedBytes: 20, TrafficResetsOn: '2027-01-01', Exempt: false,
    }))
    .mockResolvedValueOnce(json(200, { PositionTicks: 0, DurationTicks: 100, Played: true, UpdatedAt: '2026-12-03T03:00:00Z' }));

  await expect(getBtQuota()).resolves.toEqual({
    quotaBytes: 100, maxActive: null, usedBytes: 40, active: 1, torrents: 2,
    trafficQuotaBytes: 500, trafficUsedBytes: 20, trafficResetsOn: '2027-01-01', exempt: false,
  });
  await expect(saveBtPosition(FILE_ID, 96.4, 100)).resolves.toEqual({ positionTicks: 0, durationTicks: 100, played: true });
  expect(fetchMock).toHaveBeenLastCalledWith(`/Bt/Files/${FILE_ID}/Position`, {
    method: 'PUT',
    body: JSON.stringify({ PositionTicks: 96, DurationTicks: 100 }),
  });
});

it('removes by id and validates ids locally', async () => {
  fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await removeBtTorrent(TORRENT_ID);
  expect(fetchMock).toHaveBeenCalledWith(`/Bt/Torrents/${TORRENT_ID}`, { method: 'DELETE' });
  await expect(removeBtTorrent('../x')).rejects.toMatchObject({ status: 400 });
});

it('lists drive folders with their path and linked files', async () => {
  const folderId = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f13';
  fetchMock.mockResolvedValueOnce(json(200, {
    Folder: { Id: folderId, Name: 'Some Show' },
    Path: [],
    Items: [{
      Id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f14', ParentId: folderId, Name: 'Pilot.mp4', Kind: 'File', Size: 10,
      ChildCount: 0, UpdatedAt: '2026-12-03T03:00:00Z',
      File: {
        FileId: FILE_ID, TorrentId: TORRENT_ID, TorrentName: 'Some Show', TorrentState: 'Completed', MediaKind: 'Video',
        Completed: 10, Available: 10, Playable: true, Downloadable: true, Position: null,
      },
    }],
  }));
  await expect(listBtDrive(folderId)).resolves.toMatchObject({
    folder: { id: folderId, name: 'Some Show' },
    items: [{ name: 'Pilot.mp4', kind: 'File', file: { fileId: FILE_ID, downloadable: true } }],
  });
  expect(fetchMock).toHaveBeenCalledWith(`/Bt/Drive/Nodes?ParentId=${folderId}`, {});
  await expect(listBtDrive('../x')).rejects.toMatchObject({ status: 400 });
});

it('edits the drive with validated names and explicit top-level moves', async () => {
  const nodeId = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f15';
  fetchMock
    .mockResolvedValueOnce(json(201, { Id: nodeId, Name: 'Movies' }))
    .mockResolvedValueOnce(json(200, { Id: nodeId, Name: 'Films' }))
    .mockResolvedValueOnce(json(200, { Deleted: 3 }))
    .mockResolvedValueOnce(json(409, { Code: 'NameTaken' }));

  await expect(createBtFolder(null, ' Movies ')).resolves.toEqual({ id: nodeId, name: 'Movies' });
  expect(fetchMock).toHaveBeenLastCalledWith('/Bt/Drive/Folders', { method: 'POST', body: JSON.stringify({ ParentId: null, Name: 'Movies' }) });
  await updateBtNode(nodeId, { name: 'Films', parentId: null });
  expect(fetchMock).toHaveBeenLastCalledWith(`/Bt/Drive/Nodes/${nodeId}`, { method: 'PATCH', body: JSON.stringify({ Name: 'Films', ParentId: null }) });
  await expect(deleteBtNodes([nodeId])).resolves.toBe(3);
  await expect(createBtFolder(null, 'Movies')).rejects.toMatchObject({ code: 'NameTaken' });
  for (const bad of ['', 'a/b', 'a\\b', '..', 'x'.repeat(256)]) {
    await expect(createBtFolder(null, bad)).rejects.toMatchObject({ code: 'InvalidName' });
  }
  expect(fetchMock).toHaveBeenCalledTimes(4);
});

it('returns download URLs only for the requested file', async () => {
  fetchMock
    .mockResolvedValueOnce(json(200, { DownloadUrl: `/Bt/Files/${FILE_ID}/Download?PlaybackTicket=t`, ExpiresAt: '2026-12-03T08:00:00Z' }))
    .mockResolvedValueOnce(json(200, { DownloadUrl: 'https://evil.example/x', ExpiresAt: '2026-12-03T08:00:00Z' }));
  await expect(issueBtDownload(FILE_ID)).resolves.toBe(`${window.location.origin}/Bt/Files/${FILE_ID}/Download?PlaybackTicket=t`);
  await expect(issueBtDownload(FILE_ID)).rejects.toMatchObject({ kind: 'invalid-response' });
});

it('reads own traffic and space, and retries tasks', async () => {
  fetchMock
    .mockResolvedValueOnce(json(200, {
      Days: [{ Day: '2026-12-03', DownloadedBytes: 5, UploadedBytes: 1, StreamBytes: 2 }],
      MonthUsedBytes: 7, QuotaBytes: null, MonthStartsOn: '2026-12-01', ResetsOn: '2027-01-01', Exempt: false,
    }))
    .mockResolvedValueOnce(json(200, {
      UsedBytes: 10, QuotaBytes: 100, Exempt: false,
      Kinds: [{ MediaKind: 'Video', Bytes: 10, Files: 1 }],
      Torrents: [{ TorrentId: TORRENT_ID, Name: 'Some Show', State: 'Completed', Bytes: 10, Files: 1 }],
    }))
    .mockResolvedValueOnce(json(200, { ...torrent, State: 'Downloading' }));

  await expect(getBtTraffic(1000)).resolves.toMatchObject({ monthUsedBytes: 7, days: [{ day: '2026-12-03', streamBytes: 2 }] });
  expect(fetchMock).toHaveBeenNthCalledWith(1, '/Bt/Traffic?Days=365', {});
  await expect(getBtSpace()).resolves.toMatchObject({ usedBytes: 10, kinds: [{ mediaKind: 'Video' }], torrents: [{ name: 'Some Show' }] });
  await expect(retryBtTorrent(TORRENT_ID)).resolves.toMatchObject({ state: 'Downloading' });
  expect(fetchMock).toHaveBeenLastCalledWith(`/Bt/Torrents/${TORRENT_ID}/Retry`, { method: 'POST' });
});

it('applies live progress over the listed task', () => {
  const listed = {
    id: TORRENT_ID, name: 'Some Show', state: 'Downloading' as const, problem: null, progress: 0.1, downloadRate: 0, uploadRate: 0,
    completedBytes: 1, totalSize: 10, createdAt: '2026-12-03T01:00:00Z', completedAt: null, paused: false, quotaPaused: false,
    overQuota: false, detached: false,
  };
  const live = {
    id: TORRENT_ID, name: 'Some Show', state: 'Downloading', progress: 0.5, downloadRate: 2048, uploadRate: 3,
    completedBytes: 5, totalSize: 10, paused: false, quotaPaused: true, problem: null, owners: null,
  };
  expect(withLive(listed, live)).toMatchObject({ progress: 0.5, downloadRate: 2048, completedBytes: 5, quotaPaused: true });
  expect(withLive(listed, { ...live, state: 'Bogus' })).toBe(listed);
  expect(withLive(listed, undefined)).toBe(listed);
});
