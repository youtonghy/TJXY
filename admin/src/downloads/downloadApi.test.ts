import { apiRequest } from '../api/httpClient';
import {
  addDownloadTask,
  createDownloadClient,
  listDownloadClients,
  listDownloadTasks,
  testDownloadClient,
  updateDownloadClient,
  type DownloadClientDraft,
} from './downloadApi';

vi.mock('../api/httpClient', async (importOriginal) => {
  const original = await importOriginal<typeof import('../api/httpClient')>();
  return { ...original, apiRequest: vi.fn() };
});

const requestMock = vi.mocked(apiRequest);
const CLIENT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11';
const LIBRARY_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12';
const ROOT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f13';
const TASK_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f14';
const HASH = 'c12fe1c06bba254a9dc9f519b335aa7c1367a88a';

const serverClient = {
  Id: CLIENT_ID, Name: 'NAS', Kind: 'QBittorrent', BaseUrl: 'http://nas.local:8080/', Username: 'admin',
  ClientPathPrefix: '/downloads', ServerPathPrefix: '/mnt/media', Enabled: true, Revision: 2,
};
const serverTask = {
  Id: TASK_ID, ClientId: CLIENT_ID, LibraryId: LIBRARY_ID, StorageRootId: ROOT_ID, RelativePath: 'Shows',
  InfoHash: HASH, Name: 'Some Show', State: 'Downloading', Problem: null, ClientState: 'downloading',
  Progress: 0.42, DownloadRate: 1024, TotalSize: 4096, ScanJobId: null,
  CreatedAt: '2026-12-03T10:00:00Z', CompletedAt: null,
};
const draft: DownloadClientDraft = {
  name: ' NAS ', kind: 'QBittorrent', baseUrl: 'http://nas.local:8080', username: 'admin', password: '',
  clientPathPrefix: '/downloads', serverPathPrefix: '/mnt/media', enabled: true,
};

beforeEach(() => {
  requestMock.mockReset();
});

function sentBody(call = 0): unknown {
  return JSON.parse(requestMock.mock.calls[call]?.[1]?.body as string);
}

it('parses clients and tasks', async () => {
  requestMock
    .mockResolvedValueOnce({ Items: [serverClient], EncryptionAvailable: true })
    .mockResolvedValueOnce({ Items: [serverTask] });

  await expect(listDownloadClients()).resolves.toEqual({
    encryptionAvailable: true,
    items: [{
      id: CLIENT_ID, name: 'NAS', kind: 'QBittorrent', baseUrl: 'http://nas.local:8080/', username: 'admin',
      clientPathPrefix: '/downloads', serverPathPrefix: '/mnt/media', enabled: true, revision: 2,
    }],
  });
  const [task] = await listDownloadTasks();
  expect(task).toMatchObject({ id: TASK_ID, state: 'Downloading', progress: 0.42, infoHash: HASH });
});

it('rejects malformed tasks', async () => {
  requestMock.mockResolvedValueOnce({ Items: [{ ...serverTask, State: 'Exploded' }] });
  await expect(listDownloadTasks()).rejects.toMatchObject({ category: 'invalid-response' });
});

it('omits a blank password so the saved one is kept', async () => {
  requestMock.mockResolvedValue(serverClient);
  await updateDownloadClient(CLIENT_ID, draft, 2);
  expect(requestMock).toHaveBeenCalledWith(`/Admin/Downloads/Clients/${CLIENT_ID}`, expect.objectContaining({ method: 'PUT' }));
  expect(sentBody()).toEqual({
    Name: 'NAS', Kind: 'QBittorrent', BaseUrl: 'http://nas.local:8080', Username: 'admin',
    ClientPathPrefix: '/downloads', ServerPathPrefix: '/mnt/media', Enabled: true, Revision: 2,
  });
});

it('requires both path mapping prefixes together', async () => {
  await expect(createDownloadClient({ ...draft, serverPathPrefix: ' ' })).rejects.toMatchObject({ category: 'validation' });
  expect(requestMock).not.toHaveBeenCalled();
});

it('tests a saved client with its id and a new password only when typed', async () => {
  requestMock.mockResolvedValue({ Status: 'Success' });
  await testDownloadClient(draft, CLIENT_ID);
  expect(sentBody()).toEqual({ Id: CLIENT_ID, Kind: 'QBittorrent', BaseUrl: 'http://nas.local:8080', Username: 'admin' });
  await testDownloadClient({ ...draft, password: 'secret' }, null);
  expect(sentBody(1)).toEqual({ Kind: 'QBittorrent', BaseUrl: 'http://nas.local:8080', Username: 'admin', Password: 'secret' });
});

it('sends torrent files as base64', async () => {
  requestMock.mockResolvedValue({ Task: serverTask, Duplicate: false });
  const file = new File([new Uint8Array([100, 101, 58])], 'show.torrent');
  const result = await addDownloadTask({ clientId: CLIENT_ID, libraryId: LIBRARY_ID, storageRootId: ROOT_ID, relativePath: ' Shows ', source: { torrentFile: file } });
  expect(result.duplicate).toBe(false);
  expect(sentBody()).toEqual({ ClientId: CLIENT_ID, LibraryId: LIBRARY_ID, StorageRootId: ROOT_ID, RelativePath: 'Shows', TorrentFile: 'ZGU6' });
});

it('rejects empty torrent files before sending', async () => {
  await expect(addDownloadTask({
    clientId: CLIENT_ID, libraryId: LIBRARY_ID, storageRootId: ROOT_ID, relativePath: '',
    source: { torrentFile: new File([], 'empty.torrent') },
  })).rejects.toMatchObject({ category: 'validation' });
  expect(requestMock).not.toHaveBeenCalled();
});
