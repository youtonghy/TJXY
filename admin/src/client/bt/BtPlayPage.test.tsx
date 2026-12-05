import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Route, Routes } from 'react-router-dom';

import { BtPlayPage } from './BtPlayPage';

const api = vi.hoisted(() => ({
  getBtTorrentFiles: vi.fn(),
  issueBtStream: vi.fn(),
  saveBtPosition: vi.fn(),
}));

vi.mock('./btApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('./btApi')>(),
  ...api,
}));
vi.mock('../../settings/SystemLocaleProvider', () => ({
  useSystemLocale: () => ({ locale: 'en-US' }),
}));

const TORRENT_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11';
const FILE_ID = '018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12';
const torrent = {
  id: TORRENT_ID, name: 'Running Show', state: 'Downloading', problem: null, progress: 0.3, downloadRate: 10,
  totalSize: 1000, createdAt: '2026-12-03T01:00:00Z', completedAt: null, paused: false, overQuota: false,
};
const file = {
  id: FILE_ID, path: 'Running Show/e01.mp4', size: 1000, mediaKind: 'Video', completed: 300, available: 200,
  playable: true, position: { positionTicks: 300_000_000, durationTicks: 1_200_000_000, played: false },
};

beforeEach(() => {
  for (const mock of Object.values(api)) mock.mockReset();
  api.getBtTorrentFiles.mockResolvedValue({ torrent, files: [file] });
  api.issueBtStream.mockResolvedValue({ url: 'http://localhost/Bt/Files/x/stream?PlaybackTicket=t', sequentialDownload: false });
  api.saveBtPosition.mockResolvedValue({ positionTicks: 600_000_000, durationTicks: 1_200_000_000, played: false });
});

function renderPage(search = '') {
  return render(
    <MemoryRouter initialEntries={[`/app/bt/play/${TORRENT_ID}${search}`]}>
      <Routes><Route element={<BtPlayPage />} path="/app/bt/play/:torrentId" /></Routes>
    </MemoryRouter>,
  );
}

it('starts the file chosen in the drive right away', async () => {
  renderPage(`?file=${FILE_ID}`);
  await waitFor(() => { expect(api.issueBtStream).toHaveBeenCalledWith(FILE_ID); });
  expect(api.issueBtStream).toHaveBeenCalledTimes(1);
});

it('plays a file while it downloads, resumes from the saved position and saves it on pause', async () => {
  const user = userEvent.setup();
  renderPage();

  expect(await screen.findByText(/downloaded 30% · Watched to 25%/u)).toBeVisible();
  await user.click(screen.getByRole('button', { name: `Play ${file.path}` }));
  expect(api.issueBtStream).toHaveBeenCalledWith(FILE_ID);
  expect(await screen.findByText(/cannot fetch this file in order/u)).toBeVisible();

  const video = await screen.findByLabelText<HTMLVideoElement>(file.path, { selector: 'video' });
  let currentTime = 0;
  Object.defineProperty(video, 'currentTime', { configurable: true, get: () => currentTime, set: (value: number) => { currentTime = value; } });
  Object.defineProperty(video, 'duration', { configurable: true, get: () => 120 });
  fireEvent.loadedMetadata(video);
  expect(currentTime).toBe(30);

  currentTime = 60;
  fireEvent.pause(video);
  await waitFor(() => { expect(api.saveBtPosition).toHaveBeenCalledWith(FILE_ID, 600_000_000, 1_200_000_000, {}); });
  expect(await screen.findByText(/Watched to 50%/u)).toBeVisible();
});

it('saves the last position with keepalive when the player goes away', async () => {
  const user = userEvent.setup();
  const view = renderPage();
  await user.click(await screen.findByRole('button', { name: `Play ${file.path}` }));
  const video = await screen.findByLabelText<HTMLVideoElement>(file.path, { selector: 'video' });
  Object.defineProperty(video, 'currentTime', { configurable: true, get: () => 90 });
  Object.defineProperty(video, 'duration', { configurable: true, get: () => 120 });
  fireEvent.timeUpdate(video);

  view.unmount();
  expect(api.saveBtPosition).toHaveBeenCalledWith(FILE_ID, 900_000_000, 1_200_000_000, { keepalive: true });
});
