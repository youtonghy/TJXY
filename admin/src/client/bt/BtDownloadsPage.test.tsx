import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Outlet, Route, Routes } from 'react-router-dom';

import type { BtLiveState } from '../../bt/btLive';
import { BtDownloadsPage } from './BtDownloadsPage';
import type { BtDriveContext } from './btDriveContext';

const api = vi.hoisted(() => ({
  addBtTorrent: vi.fn(),
  listBtTorrents: vi.fn(),
  removeBtTorrent: vi.fn(),
  retryBtTorrent: vi.fn(),
}));

vi.mock('./btApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('./btApi')>(),
  ...api,
}));
vi.mock('../../settings/SystemLocaleProvider', () => ({
  useSystemLocale: () => ({ locale: 'en-US' }),
}));

const base = {
  problem: null, uploadRate: 0, createdAt: '2026-12-03T01:00:00Z', completedAt: null, paused: false,
  quotaPaused: false, overQuota: false, detached: false,
};
const running = {
  ...base, id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11', name: 'Running Show', state: 'Downloading', progress: 0.25,
  downloadRate: 100, completedBytes: 250, totalSize: 1000,
};
const failed = {
  ...base, id: '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12', name: 'Broken Show', state: 'Failed', progress: 0.1,
  downloadRate: 0, completedBytes: 100, totalSize: 1000, problem: 'TorrentError',
};

function renderPage(live: BtLiveState = { snapshot: null, connected: false }) {
  const context: BtDriveContext = {
    status: { enabled: true, configured: true },
    quota: null,
    live,
    reloadQuota: vi.fn(),
  };
  return render(
    <MemoryRouter initialEntries={['/app/bt/downloads']}>
      <Routes>
        <Route element={<Outlet context={context} />}>
          <Route element={<BtDownloadsPage />} path="/app/bt/downloads" />
        </Route>
      </Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  for (const mock of Object.values(api)) mock.mockReset();
  api.listBtTorrents.mockResolvedValue([running, failed]);
});

it('shows live speed and remaining time over the listed tasks', async () => {
  renderPage({
    connected: true,
    snapshot: {
      downloadRate: 300, uploadRate: 0, at: '2026-12-05T10:00:00Z',
      torrents: [{
        id: running.id, name: running.name, state: 'Downloading', progress: 0.5, downloadRate: 250, uploadRate: 0,
        completedBytes: 500, totalSize: 1000, paused: false, quotaPaused: false, problem: null, owners: null,
      }, {
        id: failed.id, name: failed.name, state: 'Failed', progress: 0.1, downloadRate: 0, uploadRate: 0,
        completedBytes: 100, totalSize: 1000, paused: false, quotaPaused: false, problem: 'TorrentError', owners: null,
      }],
    },
  });
  const tasks = await screen.findByRole('list', { name: 'Download tasks' });
  const item = within(tasks).getByText('Running Show').closest('li');
  expect(item).not.toBeNull();
  expect(item).toHaveTextContent('500 B / 1000 B');
  expect(item).toHaveTextContent('50%');
  expect(item).toHaveTextContent('250 B/s');
  expect(item).toHaveTextContent('about 2s left');
  expect(api.listBtTorrents).toHaveBeenCalledTimes(1);
});

it('filters tasks and retries a failed one', async () => {
  const user = userEvent.setup();
  api.retryBtTorrent.mockResolvedValue({ ...failed, state: 'Downloading' });
  renderPage();
  await screen.findByText('Running Show');
  await user.click(screen.getByRole('tab', { name: /Failed/ }));
  expect(screen.queryByText('Running Show')).not.toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Retry Broken Show' }));
  await waitFor(() => { expect(api.retryBtTorrent).toHaveBeenCalledWith(failed.id); });
  await waitFor(() => { expect(api.listBtTorrents).toHaveBeenCalledTimes(2); });
  expect(screen.queryByRole('button', { name: 'Retry Running Show' })).not.toBeInTheDocument();
});

it('explains a traffic pause and the traffic error when adding', async () => {
  const user = userEvent.setup();
  api.listBtTorrents.mockResolvedValue([{ ...running, quotaPaused: true }]);
  const { BtApiError } = await import('./btApi');
  api.addBtTorrent.mockRejectedValue(new BtApiError(409, 'unexpected', 'TrafficExceeded'));
  renderPage();
  expect(await screen.findByText(/this month's traffic is used up/)).toBeVisible();
  await user.type(screen.getByRole('textbox', { name: 'Magnet link' }), 'magnet:?xt=urn:btih:abc');
  await user.click(screen.getByRole('button', { name: 'Start download' }));
  expect(await screen.findByText(/used up this month's download traffic/)).toBeVisible();
});
