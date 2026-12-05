import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Outlet, Route, Routes } from 'react-router-dom';

import { BtFilesPage } from './BtFilesPage';
import type { BtDriveContext } from './btDriveContext';
import { folderChoices } from './btDriveTree';

const api = vi.hoisted(() => ({
  createBtFolder: vi.fn(),
  deleteBtNodes: vi.fn(),
  issueBtDownload: vi.fn(),
  listBtDrive: vi.fn(),
  listBtFolders: vi.fn(),
  updateBtNode: vi.fn(),
}));

vi.mock('./btApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('./btApi')>(),
  ...api,
}));
vi.mock('../../settings/SystemLocaleProvider', () => ({
  useSystemLocale: () => ({ locale: 'en-US' }),
}));

const FOLDER = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f21';
const MOVIES = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f22';
const EPISODE = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f23';
const FILE_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f24';
const TORRENT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f25';

const folder = {
  id: FOLDER, parentId: null, name: 'Some Show', kind: 'Folder', size: 10, childCount: 1,
  updatedAt: '2026-12-03T03:00:00Z', file: null,
};
const episode = {
  id: EPISODE, parentId: FOLDER, name: 'e01.mp4', kind: 'File', size: 10, childCount: 0, updatedAt: '2026-12-03T03:00:00Z',
  file: {
    fileId: FILE_ID, torrentId: TORRENT_ID, torrentName: 'Some Show', torrentState: 'Completed', mediaKind: 'Video',
    completed: 10, available: 10, playable: true, downloadable: true, position: null,
  },
};

function renderPage(path = '/app/bt/files') {
  const context: BtDriveContext = {
    status: { enabled: true, configured: true },
    quota: null,
    live: { snapshot: null, connected: false },
    reloadQuota: vi.fn(),
  };
  return render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route element={<Outlet context={context} />}>
          <Route element={<BtFilesPage />} path="/app/bt/files" />
          <Route element={<BtFilesPage />} path="/app/bt/files/:folderId" />
        </Route>
        <Route element={<p>player</p>} path="/app/bt/play/:torrentId" />
      </Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  for (const mock of Object.values(api)) mock.mockReset();
  api.listBtDrive.mockImplementation((parent: string | null) => Promise.resolve(parent === null
    ? { folder: null, path: [], items: [folder] }
    : { folder: { id: FOLDER, name: 'Some Show' }, path: [], items: [episode] }));
  api.listBtFolders.mockResolvedValue([
    { id: FOLDER, parentId: null, name: 'Some Show' },
    { id: MOVIES, parentId: null, name: 'Movies' },
  ]);
});

it('opens folders with a breadcrumb back to the top level', async () => {
  const user = userEvent.setup();
  renderPage();
  await user.click(await screen.findByRole('link', { name: 'Some Show' }));
  expect(await screen.findByText('e01.mp4')).toBeVisible();
  expect(api.listBtDrive).toHaveBeenLastCalledWith(FOLDER);
  const path = screen.getByRole('navigation', { name: 'Folder path' });
  expect(within(path).getByRole('link', { name: 'My files' })).toHaveAttribute('href', '/app/bt/files');
  expect(within(path).getByText('Some Show')).toHaveAttribute('aria-current', 'page');
});

it('renames, moves and deletes entries through the drive API only', async () => {
  const user = userEvent.setup();
  api.updateBtNode.mockResolvedValue(undefined);
  api.deleteBtNodes.mockResolvedValue(1);
  renderPage(`/app/bt/files/${FOLDER}`);
  await screen.findByText('e01.mp4');

  await user.click(screen.getByRole('button', { name: 'Rename e01.mp4' }));
  const name = await screen.findByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'Pilot.mp4');
  await user.click(screen.getByRole('button', { name: 'Rename' }));
  await waitFor(() => { expect(api.updateBtNode).toHaveBeenCalledWith(EPISODE, { name: 'Pilot.mp4' }); });

  await user.click(screen.getByRole('button', { name: 'Move e01.mp4' }));
  await user.click(await screen.findByRole('option', { name: 'Movies' }));
  await user.click(screen.getByRole('button', { name: 'Move here' }));
  await waitFor(() => { expect(api.updateBtNode).toHaveBeenLastCalledWith(EPISODE, { parentId: MOVIES }); });

  await user.click(screen.getByRole('button', { name: 'Delete e01.mp4' }));
  await user.click(await screen.findByRole('button', { name: 'Delete' }));
  await waitFor(() => { expect(api.deleteBtNodes).toHaveBeenCalledWith([EPISODE]); });
});

it('shows a name clash from the server in the dialog', async () => {
  const user = userEvent.setup();
  const { BtApiError } = await import('./btApi');
  api.createBtFolder.mockRejectedValue(new BtApiError(409, 'unexpected', 'NameTaken'));
  renderPage();
  await screen.findByText('Some Show');
  await user.click(screen.getByRole('button', { name: 'New folder' }));
  await user.type(await screen.findByRole('textbox', { name: 'Name' }), 'Some Show');
  await user.click(screen.getByRole('button', { name: 'Create' }));
  expect(await screen.findByText('This folder already has an item with that name.')).toBeVisible();
  expect(api.createBtFolder).toHaveBeenCalledWith(null, 'Some Show');
});

it('plays and downloads linked files', async () => {
  const user = userEvent.setup();
  api.issueBtDownload.mockResolvedValue('http://localhost/Bt/Files/x/Download?PlaybackTicket=t');
  const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => undefined);
  renderPage(`/app/bt/files/${FOLDER}`);
  await user.click(await screen.findByRole('button', { name: 'Download e01.mp4' }));
  await waitFor(() => { expect(click).toHaveBeenCalled(); });
  expect(api.issueBtDownload).toHaveBeenCalledWith(FILE_ID);
  await user.click(screen.getByRole('button', { name: 'Play e01.mp4' }));
  expect(await screen.findByText('player')).toBeVisible();
  click.mockRestore();
});

it('offers every folder but the moved one and its subfolders', () => {
  const folders = [
    { id: 'a', parentId: null, name: 'A' },
    { id: 'b', parentId: 'a', name: 'B' },
    { id: 'c', parentId: null, name: 'C' },
  ];
  expect(folderChoices(folders, { id: 'a', kind: 'Folder' }).map(({ folder: item }) => item.id)).toEqual(['c']);
  expect(folderChoices(folders, { id: 'x', kind: 'File' }).map(({ folder: item, depth }) => `${item.id}${String(depth)}`)).toEqual(['a0', 'b1', 'c0']);
});
