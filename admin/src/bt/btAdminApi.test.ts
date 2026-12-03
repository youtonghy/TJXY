import { apiRequest } from '../api/httpClient';
import {
  deleteBtOrphan,
  getBtOverview,
  listBtOrphans,
  listBtSpaceTorrents,
  listBtUsers,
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
  TotalSize: 100, Paused: false, OverQuota: false, CreatedAt: '2026-12-03T10:00:00Z', CompletedAt: null,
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
      DefaultDownloadLimit: null, DefaultUploadLimit: null,
    })
    .mockResolvedValueOnce({ UserId: USER_ID, Enabled: true, QuotaOverride: 5, MaxActiveOverride: null, UsedBytes: 0, Active: 0, Torrents: 0 });

  await expect(saveBtSpaceSettings(CLIENT_ID, ' /srv/bt ', { quotaBytes: 10, maxActive: 3, downloadLimit: null, uploadLimit: null }, 1))
    .resolves.toMatchObject({ revision: 2, defaults: { quotaBytes: 10, maxActive: 3 } });
  expect(requestMock).toHaveBeenNthCalledWith(1, '/Admin/Bt/Settings', {
    method: 'PUT',
    body: JSON.stringify({
      ClientId: CLIENT_ID, RootPath: '/srv/bt', DefaultQuotaBytes: 10, DefaultMaxActive: 3,
      DefaultDownloadLimit: null, DefaultUploadLimit: null, Revision: 1,
    }),
  });
  await expect(saveBtUser(USER_ID, true, 5, null)).resolves.toMatchObject({ quotaOverride: 5 });
  expect(requestMock).toHaveBeenLastCalledWith(`/Admin/Bt/Users/${USER_ID}`, {
    method: 'PUT',
    body: JSON.stringify({ Enabled: true, QuotaBytes: 5, MaxActive: null }),
  });
});

it('maps the overview, users and orphans', async () => {
  const traffic = { Days: [{ Day: '2026-12-04', DownloadedBytes: 1, UploadedBytes: 2, StreamBytes: 3 }], Users: [{ UserId: USER_ID, Username: null, StreamBytes: 3 }] };
  requestMock
    .mockResolvedValueOnce({ StateCounts: { Downloading: 2 }, TotalSize: 10, DownloadRate: 1, UploadRate: 2, Disk: null, Traffic: traffic })
    .mockResolvedValueOnce({ Items: [{
      UserId: USER_ID, Username: 'bob', IsAdmin: false, Disabled: false, Enabled: true, QuotaOverride: null,
      MaxActiveOverride: 2, EffectiveQuotaBytes: 100, EffectiveMaxActive: 2, UsedBytes: 50, Active: 1, Torrents: 1, StreamBytes30Days: 9,
    }] })
    .mockResolvedValueOnce({ RootPath: '/srv/bt', Writable: true, Items: [{ InfoHash: HASH, Size: 4, SizeTruncated: false, ModifiedAt: null }] })
    .mockResolvedValueOnce(undefined);

  await expect(getBtOverview()).resolves.toMatchObject({ stateCounts: { Downloading: 2 }, traffic: { users: [{ username: null, streamBytes: 3 }] } });
  await expect(listBtUsers()).resolves.toEqual([expect.objectContaining({ effectiveQuotaBytes: 100, streamBytes30Days: 9 })]);
  await expect(listBtOrphans()).resolves.toMatchObject({ writable: true, items: [{ infoHash: HASH }] });
  await deleteBtOrphan(HASH);
  expect(requestMock).toHaveBeenLastCalledWith(`/Admin/Bt/Orphans/${HASH}`, { method: 'DELETE' });
  await expect(deleteBtOrphan('../../etc')).rejects.toMatchObject({ status: 400 });
});
