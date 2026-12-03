import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';

import { listLibraries } from '../libraries/libraryApi';
import { renderWithAdmin } from '../test/renderWithAdmin';
import { DownloadsPage } from './DownloadsPage';
import {
  createDownloadClient,
  listDownloadClients,
  listDownloadTasks,
  testDownloadClient,
  type DownloadClient,
  type DownloadTask,
} from './downloadApi';

vi.mock('./downloadApi', async (importOriginal) => {
  const original = await importOriginal<typeof import('./downloadApi')>();
  return {
    ...original,
    createDownloadClient: vi.fn(),
    listDownloadClients: vi.fn(),
    listDownloadTasks: vi.fn(),
    testDownloadClient: vi.fn(),
  };
});
vi.mock('../libraries/libraryApi', async (importOriginal) => {
  const original = await importOriginal<typeof import('../libraries/libraryApi')>();
  return { ...original, listLibraries: vi.fn() };
});

const clientsMock = vi.mocked(listDownloadClients);
const tasksMock = vi.mocked(listDownloadTasks);
const librariesMock = vi.mocked(listLibraries);
const createMock = vi.mocked(createDownloadClient);
const testMock = vi.mocked(testDownloadClient);

const client: DownloadClient = {
  id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11', name: 'NAS', kind: 'QBittorrent', baseUrl: 'http://nas.local:8080/',
  username: 'admin', clientPathPrefix: null, serverPathPrefix: null, enabled: true, revision: 1,
};
const task: DownloadTask = {
  id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f14', clientId: client.id, libraryId: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12',
  storageRootId: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f13', relativePath: 'Shows', infoHash: 'c12fe1c06bba254a9dc9f519b335aa7c1367a88a',
  name: 'Some Show', state: 'Downloading', problem: 'Unreachable', clientState: 'downloading', progress: 0.425,
  downloadRate: 2048, totalSize: 1_048_576, scanJobId: null, createdAt: '2026-12-03T10:00:00Z', completedAt: null,
};

beforeEach(() => {
  clientsMock.mockReset(); tasksMock.mockReset(); librariesMock.mockReset(); createMock.mockReset(); testMock.mockReset();
  clientsMock.mockResolvedValue({ items: [client], encryptionAvailable: true });
  tasksMock.mockResolvedValue([task]);
  librariesMock.mockResolvedValue([]);
  createMock.mockResolvedValue(client);
  testMock.mockResolvedValue(undefined);
});

it('shows task progress and translates downloader problems', async () => {
  renderWithAdmin(<DownloadsPage />, { initialEntries: ['/admin/downloads'], strict: true });
  const row = (await screen.findByText('Some Show')).closest('tr');
  expect(row).not.toBeNull();
  const cells = within(row as HTMLElement);
  expect(cells.getByText('Downloading')).toBeVisible();
  expect(cells.getByText('Downloader offline')).toBeVisible();
  expect(cells.getByText(/42\.5%/u)).toBeVisible();
  expect(cells.getByText('NAS')).toBeVisible();
});

it('warns and blocks adding downloaders without credential encryption', async () => {
  clientsMock.mockResolvedValue({ items: [], encryptionAvailable: false });
  renderWithAdmin(<DownloadsPage />, { initialEntries: ['/admin/downloads'], strict: true });
  expect(await screen.findByText('Credential encryption is unavailable')).toBeVisible();
  expect(screen.getByRole('button', { name: 'Add torrent' })).toBeDisabled();
});

it('creates a downloader with an empty, masked password field by default', async () => {
  clientsMock.mockResolvedValue({ items: [], encryptionAvailable: true });
  tasksMock.mockResolvedValue([]);
  const user = userEvent.setup();
  renderWithAdmin(<DownloadsPage />, { initialEntries: ['/admin/downloads'], strict: true });
  await user.click(await screen.findByRole('tab', { name: /Downloaders/u }));
  await user.click(screen.getByRole('button', { name: 'Add downloader' }));

  const password = await screen.findByLabelText('Password');
  expect(password).toHaveValue('');
  expect(password).toHaveAttribute('type', 'password');

  await user.type(screen.getByRole('textbox', { name: 'Name' }), 'NAS');
  await user.type(screen.getByRole('textbox', { name: 'Web UI address' }), 'http://nas.local:8080');
  await user.type(password, 'secret');
  await user.click(screen.getByRole('button', { name: 'Test connection' }));
  await waitFor(() => { expect(testMock).toHaveBeenCalledWith(expect.objectContaining({ password: 'secret' }), null); });

  await user.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => {
    expect(createMock).toHaveBeenCalledWith(expect.objectContaining({
      name: 'NAS', kind: 'QBittorrent', baseUrl: 'http://nas.local:8080', password: 'secret', enabled: true,
    }));
  });
});
