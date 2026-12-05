import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';

import { Route, Routes } from 'react-router-dom';

import { renderWithAdmin } from '../test/renderWithAdmin';
import { BtAdminPage } from './BtAdminPage';
import type { BtSpaceTorrent, BtUserSummary } from './btAdminApi';

const api = vi.hoisted(() => ({
  deleteBtOrphan: vi.fn(),
  getBtCleanup: vi.fn(),
  getBtOverview: vi.fn(),
  openBtAdminEvents: vi.fn(),
  runBtCleanup: vi.fn(),
  getBtSpaceFiles: vi.fn(),
  listBtOrphans: vi.fn(),
  listBtSpaceTorrents: vi.fn(),
  listBtUsers: vi.fn(),
  removeBtSpaceOwner: vi.fn(),
  saveBtUser: vi.fn(),
  setBtSpaceLimits: vi.fn(),
  setBtSpacePaused: vi.fn(),
}));

vi.mock('./btAdminApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('./btAdminApi')>(),
  ...api,
}));

const HASH = 'c12fe1c06bba254a9dc9f519b335aa7c1367a88a';
const torrent: BtSpaceTorrent = {
  id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11', name: 'Some Show', infoHash: HASH, state: 'Downloading', problem: null,
  clientState: 'downloading', progress: 0.5, totalSize: 1_048_576, downloadRate: 2048, uploadRate: 1024,
  downloadedBytes: 524_288, uploadedBytes: 1024, ratio: 0, paused: false, quotaPaused: false, overQuota: false, detached: false, sequential: true,
  downloadLimit: null, uploadLimit: null, createdAt: '2026-12-03T10:00:00Z',
  owners: [{ userId: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12', username: 'bob' }],
};
const user: BtUserSummary = {
  userId: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12', username: 'bob', isAdmin: false, disabled: false, enabled: true,
  quotaOverride: null, maxActiveOverride: null, effectiveQuotaBytes: 2 * 1024 ** 3, effectiveMaxActive: 3,
  trafficQuotaOverride: null, effectiveTrafficQuotaBytes: 10 * 1024 ** 3, trafficUsedBytes: 1024 ** 3,
  usedBytes: 1024 ** 3, active: 1, torrents: 1, streamBytes30Days: 4096,
};
const traffic = { days: [{ day: '2026-12-04', downloadedBytes: 10, uploadedBytes: 5, streamBytes: 1 }], users: [] };

beforeEach(() => {
  for (const mock of Object.values(api)) mock.mockReset();
  api.getBtOverview.mockResolvedValue({
    stateCounts: { Downloading: 1 }, totalSize: 1_048_576, downloadRate: 2048, uploadRate: 1024,
    disk: { availableBytes: 50, totalBytes: 100 }, traffic, pendingCleanupBytes: 0,
  });
  api.openBtAdminEvents.mockResolvedValue(new Response(null, { status: 404 }));
  api.getBtCleanup.mockResolvedValue({
    graceDays: 7, totalBytes: 5, torrents: [],
    files: [{ fileId: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f14', torrentId: torrent.id, torrentName: 'Some Show', path: 'Some Show/readme.nfo', size: 5, unreferencedAt: '2026-12-01T00:00:00Z', dueAt: '2026-12-08T00:00:00Z' }],
  });
  api.runBtCleanup.mockResolvedValue({ removedTorrents: 0, purgedFiles: 1 });
  api.listBtSpaceTorrents.mockResolvedValue([torrent]);
  api.listBtUsers.mockResolvedValue([user]);
  api.listBtOrphans.mockResolvedValue({ rootPath: '/srv/bt', writable: true, items: [{ infoHash: HASH.replace('c', 'd'), size: 2048, sizeTruncated: false, modifiedAt: null }] });
  api.getBtSpaceFiles.mockResolvedValue({
    torrent,
    files: [{ id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f13', path: 'Some Show/e01.mkv', size: 1000, mediaKind: 'Video', completed: 250, available: 100 }],
  });
  api.setBtSpacePaused.mockResolvedValue({ ...torrent, paused: true });
  api.saveBtUser.mockResolvedValue({});
  api.deleteBtOrphan.mockResolvedValue(undefined);
});

function renderPage(path = '/admin/bt/overview') {
  return renderWithAdmin(
    <Routes><Route element={<BtAdminPage />} path="/admin/bt/:tab" /></Routes>,
    { initialEntries: [path], strict: true },
  );
}

it('shows live totals on the overview', async () => {
  renderPage();
  expect(await screen.findByText('2.0 KiB/s')).toBeVisible();
  expect(screen.getByText('50 B free')).toBeVisible();
  expect(screen.getByRole('img', { name: 'Daily traffic chart' })).toBeInTheDocument();
});

it('pauses a torrent and opens its files from the task list', async () => {
  const actor = userEvent.setup();
  renderPage();
  await actor.click(await screen.findByRole('tab', { name: /Download tasks/u }));

  const row = (await screen.findByText('Some Show')).closest('tr');
  if (row === null) throw new Error('expected a row');
  expect(within(row).getByText('bob')).toBeVisible();
  await actor.click(within(row).getByRole('button', { name: 'Pause Some Show' }));
  await waitFor(() => { expect(api.setBtSpacePaused).toHaveBeenCalledWith(torrent.id, true); });

  await actor.click(within(row).getByRole('button', { name: 'Files Some Show' }));
  expect(await screen.findByText('Some Show/e01.mkv')).toBeVisible();
  expect(screen.getByText(/25% · playable to 100 B/u)).toBeVisible();
});

it('saves a user quota override in GiB', async () => {
  const actor = userEvent.setup();
  renderPage();
  await actor.click(await screen.findByRole('tab', { name: /Users/u }));

  expect(await screen.findByText(/1\.0 GiB \/ 2\.0 GiB/u)).toBeVisible();
  await actor.click(screen.getByRole('button', { name: 'Edit bob' }));
  const dialog = await screen.findByRole('dialog');
  await actor.type(within(dialog).getByRole('textbox', { name: 'Storage quota (GiB)' }), '10');
  await actor.click(within(dialog).getByRole('button', { name: 'Save' }));

  await waitFor(() => { expect(api.saveBtUser).toHaveBeenCalledWith(user.userId, true, { quotaBytes: 10 * 1024 ** 3, maxActive: null, trafficQuotaBytes: null }); });
});

it('deletes an orphan folder after confirmation', async () => {
  const actor = userEvent.setup();
  renderPage();
  await actor.click(await screen.findByRole('tab', { name: /Files/u }));

  const orphan = HASH.replace('c', 'd');
  await actor.click(await screen.findByRole('button', { name: `Delete ${orphan}` }));
  const dialog = await screen.findByRole('dialog', { name: 'Delete this orphan folder?' });
  await actor.click(within(dialog).getByRole('button', { name: 'Delete folder' }));

  await waitFor(() => { expect(api.deleteBtOrphan).toHaveBeenCalledWith(orphan); });
});

it('opens a tab from its URL and runs the cleanup after confirmation', async () => {
  const actor = userEvent.setup();
  renderPage('/admin/bt/files');
  expect(await screen.findByText('Some Show/readme.nfo')).toBeVisible();
  expect(screen.getByRole('tab', { name: /Files/u })).toHaveAttribute('aria-selected', 'true');
  await actor.click(screen.getByRole('button', { name: 'Clean up now' }));
  const dialog = await screen.findByRole('dialog', { name: 'Delete everything now?' });
  await actor.click(within(dialog).getByRole('button', { name: 'Delete now' }));
  await waitFor(() => { expect(api.runBtCleanup).toHaveBeenCalledTimes(1); });
});

it('shows traffic usage per user', async () => {
  renderPage('/admin/bt/users');
  expect(await screen.findByText(/1\.0 GiB \/ 10\.0 GiB/u)).toBeVisible();
});
