import { apiRequest } from '../api/httpClient';
import {
  deleteBtOrphan,
  getBtCleanup,
  getBtOverview,
  listBtOrphans,
  listBtSpaceTorrents,
  listBtUsers,
  runBtCleanup,
  saveBtSpaceSettings,
  saveBtUser,
  setBtSpaceLimits,
  setBtSpacePaused,
} from './btAdminApi';

vi.mock('../api/httpClient', async (importOriginal) => {
  const original = await importOriginal<typeof import('../api/httpClient')>();
  return { ...original, apiRequest: vi.fn() };
});

const requestMock = vi.mocked(apiRequest);
const TORRENT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11';
const USER_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12';
const CLIENT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f13';
const HASH = 'c12fe1c06bba254a9dc9f519b335aa7c1367a88a';

const serverTorrent = {
  Id: TORRENT_ID, Name: 'Show', State: 'Downloading', Problem: null, Progress: 0.5, DownloadRate: 10,
  TotalSize: 100, Paused: false, QuotaPaused: false, OverQuota: false, Detached: false, CompletedBytes: 50, CreatedAt: '2026-12-03T10:00:00Z', CompletedAt: null,
  InfoHash: HASH, ClientId: CLIENT_ID, ClientState: 'downloading', UploadRate: 5, DownloadedBytes: 50,
  UploadedBytes: 20, Ratio: 0.2, DownloadLimit: null, UploadLimit: 2048, Sequential: true,
  Owners: [{ UserId: USER_ID, Username: 'bob' }],
};

beforeEach(() => {
  requestMock.mockReset();
});

it('lists torrents with filters in the query and maps admin fields strictly', async () => {
  requestMock
    .mockResolvedValueOnce({ Items: [serverTorrent] })
    .mockResolvedValueOnce({ Items: [{ ...serverTorrent, Paused: 'no' }] });

  await expect(listBtSpaceTorrents({ state: 'Downloading', userId: USER_ID, search: ' show ' })).resolves.toEqual([
    expect.objectContaining({ id: TORRENT_ID, uploadLimit: 2048, ratio: 0.2, owners: [{ userId: USER_ID, username: 'bob' }] }),
  ]);
  expect(requestMock).toHaveBeenNthCalledWith(1, `/Admin/Bt/Torrents?State=Downloading&UserId=${USER_ID}&Search=show`, {});
  await expect(listBtSpaceTorrents()).rejects.toThrow();
});

it('sends torrent controls to the right endpoints', async () => {
  requestMock.mockResolvedValue(serverTorrent);
  await setBtSpacePaused(TORRENT_ID, true);
  await setBtSpacePaused(TORRENT_ID, false);
  await setBtSpaceLimits(TORRENT_ID, 1024, null);
  expect(requestMock.mock.calls).toEqual([
    [`/Admin/Bt/Torrents/${TORRENT_ID}/Pause`, { method: 'POST' }],
    [`/Admin/Bt/Torrents/${TORRENT_ID}/Resume`, { method: 'POST' }],
    [`/Admin/Bt/Torrents/${TORRENT_ID}/Limits`, { method: 'PUT', body: JSON.stringify({ DownloadLimit: 1024, UploadLimit: null }) }],
  ]);
  await expect(setBtSpacePaused('../x', true)).rejects.toMatchObject({ status: 400 });
});

it('saves settings with defaults and user quotas', async () => {
  requestMock
    .mockResolvedValueOnce({
      ClientId: CLIENT_ID, RootPath: '/srv/bt', Revision: 2, DefaultQuotaBytes: 10, DefaultMaxActive: 3,
      DefaultDownloadLimit: null, DefaultUploadLimit: null, DefaultTrafficQuotaBytes: 50,
      LiveIntervalSeconds: 3, CleanupGraceDays: 7,
    })
    .mockResolvedValueOnce({
      UserId: USER_ID, Enabled: true, QuotaOverride: 5, MaxActiveOverride: null, TrafficQuotaOverride: 9,
      UsedBytes: 0, Active: 0, Torrents: 0, TrafficUsedBytes: 1,
    });

  await expect(saveBtSpaceSettings(
    CLIENT_ID,
    ' /srv/bt ',
    { quotaBytes: 10, maxActive: 3, downloadLimit: null, uploadLimit: null, trafficQuotaBytes: 50 },
    { liveIntervalSeconds: 3, cleanupGraceDays: 7 },
    1,
  )).resolves.toMatchObject({ revision: 2, defaults: { quotaBytes: 10, maxActive: 3, trafficQuotaBytes: 50 }, policy: { liveIntervalSeconds: 3, cleanupGraceDays: 7 } });
  expect(requestMock).toHaveBeenNthCalledWith(1, '/Admin/Bt/Settings', {
    method: 'PUT',
    body: JSON.stringify({
      ClientId: CLIENT_ID, RootPath: '/srv/bt', DefaultQuotaBytes: 10, DefaultMaxActive: 3,
      DefaultDownloadLimit: null, DefaultUploadLimit: null, DefaultTrafficQuotaBytes: 50,
      LiveIntervalSeconds: 3, CleanupGraceDays: 7, Revision: 1,
    }),
  });
  await expect(saveBtUser(USER_ID, true, { quotaBytes: 5, maxActive: null, trafficQuotaBytes: 9 }))
    .resolves.toMatchObject({ quotaOverride: 5, trafficQuotaOverride: 9, trafficUsedBytes: 1 });
  expect(requestMock).toHaveBeenLastCalledWith(`/Admin/Bt/Users/${USER_ID}`, {
    method: 'PUT',
    body: JSON.stringify({ Enabled: true, QuotaBytes: 5, MaxActive: null, TrafficQuotaBytes: 9 }),
  });
});

it('maps the overview, users and orphans', async () => {
  const traffic = { Days: [{ Day: '2026-12-04', DownloadedBytes: 1, UploadedBytes: 2, StreamBytes: 3 }], Users: [{ UserId: USER_ID, Username: null, StreamBytes: 3, DownloadedBytes: 4, UploadedBytes: 1 }] };
  requestMock
    .mockResolvedValueOnce({ StateCounts: { Downloading: 2 }, TotalSize: 10, DownloadRate: 1, UploadRate: 2, Disk: null, Traffic: traffic, PendingCleanupBytes: 6 })
    .mockResolvedValueOnce({ Items: [{
      UserId: USER_ID, Username: 'bob', IsAdmin: false, Disabled: false, Enabled: true, QuotaOverride: null,
      MaxActiveOverride: 2, EffectiveQuotaBytes: 100, EffectiveMaxActive: 2, TrafficQuotaOverride: null, EffectiveTrafficQuotaBytes: 1000, TrafficUsedBytes: 20, UsedBytes: 50, Active: 1, Torrents: 1, StreamBytes30Days: 9,
    }] })
    .mockResolvedValueOnce({ RootPath: '/srv/bt', Writable: true, Items: [{ InfoHash: HASH, Size: 4, SizeTruncated: false, ModifiedAt: null }] })
    .mockResolvedValueOnce(undefined);

  await expect(getBtOverview()).resolves.toMatchObject({
    stateCounts: { Downloading: 2 }, pendingCleanupBytes: 6, traffic: { users: [{ username: null, streamBytes: 3, downloadedBytes: 4 }] },
  });
  await expect(listBtUsers()).resolves.toEqual([expect.objectContaining({ effectiveQuotaBytes: 100, streamBytes30Days: 9, effectiveTrafficQuotaBytes: 1000, trafficUsedBytes: 20 })]);
  await expect(listBtOrphans()).resolves.toMatchObject({ writable: true, items: [{ infoHash: HASH }] });
  await deleteBtOrphan(HASH);
  expect(requestMock).toHaveBeenLastCalledWith(`/Admin/Bt/Orphans/${HASH}`, { method: 'DELETE' });
  await expect(deleteBtOrphan('../../etc')).rejects.toMatchObject({ status: 400 });
});

it('reads the cleanup list and runs the cleanup', async () => {
  requestMock
    .mockResolvedValueOnce({
      GraceDays: 7, TotalBytes: 15,
      Torrents: [{ TorrentId: TORRENT_ID, Name: 'Show', InfoHash: HASH, Size: 10, ReleasedAt: '2026-12-01T00:00:00Z', DueAt: '2026-12-08T00:00:00Z' }],
      Files: [{
        FileId: USER_ID, TorrentId: TORRENT_ID, TorrentName: 'Show', Path: 'Show/readme.nfo', Size: 5,
        UnreferencedAt: '2026-12-02T00:00:00Z', DueAt: '2026-12-09T00:00:00Z',
      }],
    })
    .mockResolvedValueOnce({ RemovedTorrents: 1, PurgedFiles: 1 })
    .mockResolvedValueOnce({ GraceDays: 7, TotalBytes: 0, Torrents: [{ TorrentId: TORRENT_ID }], Files: [] });

  await expect(getBtCleanup()).resolves.toMatchObject({ graceDays: 7, torrents: [{ infoHash: HASH }], files: [{ path: 'Show/readme.nfo' }] });
  await expect(runBtCleanup()).resolves.toEqual({ removedTorrents: 1, purgedFiles: 1 });
  expect(requestMock).toHaveBeenLastCalledWith('/Admin/Bt/Cleanup/Run', { method: 'POST' });
  await expect(getBtCleanup()).rejects.toThrow();
});
