import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';

import { BtPage } from './BtPage';

const api = vi.hoisted(() => ({
  addBtTorrent: vi.fn(),
  getBtQuota: vi.fn(),
  getBtStatus: vi.fn(),
  listBtTorrents: vi.fn(),
  removeBtTorrent: vi.fn(),
}));

vi.mock('./btApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('./btApi')>(),
  ...api,
}));
vi.mock('../../settings/SystemLocaleProvider', () => ({
  useSystemLocale: () => ({ locale: 'en-US' }),
}));

const completed = {
  id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11',
  name: 'Finished Show',
  state: 'Completed',
  problem: null,
  progress: 1,
  downloadRate: 0,
  totalSize: 2048,
  createdAt: '2026-12-03T01:00:00Z',
  completedAt: '2026-12-03T02:00:00Z',
  paused: false,
  overQuota: false,
};
const downloading = {
  ...completed,
  id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12',
  name: 'Running Show',
  state: 'Downloading',
  problem: 'Unreachable',
  progress: 0.42,
  downloadRate: 1024,
  completedAt: null,
};

beforeEach(() => {
  for (const mock of Object.values(api)) mock.mockReset();
  api.getBtStatus.mockResolvedValue({ enabled: true, configured: true });
  api.listBtTorrents.mockResolvedValue([completed, downloading]);
  api.getBtQuota.mockResolvedValue({ quotaBytes: 4096, maxActive: 2, usedBytes: 2048, active: 1, torrents: 2, exempt: false });
});

function renderPage() {
  return render(<MemoryRouter><BtPage /></MemoryRouter>);
}

it('explains when the account has no BT access and does not list torrents', async () => {
  api.getBtStatus.mockResolvedValue({ enabled: false, configured: true });
  renderPage();

  expect(await screen.findByText(/not enabled for your account/u)).toBeVisible();
  expect(api.listBtTorrents).not.toHaveBeenCalled();
  expect(screen.queryByRole('button', { name: 'Start download' })).not.toBeInTheDocument();
});

it('lists only the user torrents with progress, problems, and an open link once complete', async () => {
  renderPage();

  const list = await screen.findByRole('list', { name: 'My torrents' });
  const [finished, running] = within(list).getAllByRole('listitem');
  if (finished === undefined || running === undefined) throw new Error('expected two torrents');
  expect(within(finished).getByRole('link', { name: 'Open' })).toHaveAttribute('href', `/app/bt/${completed.id}`);
  expect(within(running).queryByRole('link', { name: 'Open' })).not.toBeInTheDocument();
  expect(within(running).getByRole('link', { name: 'Watch while downloading' })).toHaveAttribute('href', `/app/bt/${downloading.id}`);
  expect(screen.getByRole('progressbar', { name: 'Storage used' })).toHaveAttribute('aria-valuenow', '50');
  expect(screen.getByText(/2\.0 KiB \/ 4\.0 KiB/u)).toBeVisible();
  expect(within(running).getByText('Downloader offline')).toBeVisible();
  expect(within(running).getByText(/42%/u)).toBeVisible();
});

it('submits a magnet link and reports a shared torrent', async () => {
  const user = userEvent.setup();
  api.addBtTorrent.mockResolvedValue({ torrent: completed, duplicate: true });
  renderPage();

  await user.type(await screen.findByRole('textbox', { name: 'Magnet link' }), 'magnet:?xt=urn:btih:abc');
  await user.click(screen.getByRole('button', { name: 'Start download' }));

  await waitFor(() => { expect(api.addBtTorrent).toHaveBeenCalledWith({ magnetUri: 'magnet:?xt=urn:btih:abc' }); });
  expect(await screen.findByText(/already downloaded or downloading/u)).toBeVisible();
  await waitFor(() => { expect(api.listBtTorrents).toHaveBeenCalledTimes(2); });
});

it('hides the add form until an administrator configures the BT space', async () => {
  api.getBtStatus.mockResolvedValue({ enabled: true, configured: false });
  renderPage();

  expect(await screen.findByText(/has not set up BT downloads yet/u)).toBeVisible();
  expect(screen.queryByRole('button', { name: 'Start download' })).not.toBeInTheDocument();
});

it('removes a torrent from the list after confirmation', async () => {
  const user = userEvent.setup();
  api.removeBtTorrent.mockResolvedValue(undefined);
  renderPage();

  await user.click(await screen.findByRole('button', { name: 'Remove Finished Show' }));
  const dialog = await screen.findByRole('dialog', { name: 'Remove this torrent?' });
  expect(dialog).toHaveTextContent('only when nobody else still has it');
  await user.click(within(dialog).getByRole('button', { name: 'Remove' }));

  await waitFor(() => { expect(api.removeBtTorrent).toHaveBeenCalledWith(completed.id); });
});
