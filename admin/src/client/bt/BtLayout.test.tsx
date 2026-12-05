import { render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';

import { BtLayout } from './BtLayout';

const api = vi.hoisted(() => ({
  getBtQuota: vi.fn(),
  getBtStatus: vi.fn(),
  openBtEvents: vi.fn(),
}));

vi.mock('./btApi', async (importOriginal) => ({
  ...await importOriginal<typeof import('./btApi')>(),
  ...api,
}));
vi.mock('../../settings/SystemLocaleProvider', () => ({
  useSystemLocale: () => ({ locale: 'en-US' }),
}));

function renderLayout() {
  return render(
    <MemoryRouter initialEntries={['/app/bt/space']}>
      <Routes>
        <Route element={<BtLayout />} path="/app/bt">
          <Route element={<p>space page</p>} path="space" />
        </Route>
      </Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  for (const mock of Object.values(api)) mock.mockReset();
  api.openBtEvents.mockResolvedValue(new Response(null, { status: 404 }));
  api.getBtQuota.mockResolvedValue({
    quotaBytes: 2048, maxActive: null, usedBytes: 1024, active: 0, torrents: 1,
    trafficQuotaBytes: null, trafficUsedBytes: 512, trafficResetsOn: '2027-01-01', exempt: false,
  });
});

it('shows space and traffic next to the drive navigation', async () => {
  api.getBtStatus.mockResolvedValue({ enabled: true, configured: false });
  renderLayout();
  const status = await screen.findByRole('group', { name: 'Drive status' });
  await waitFor(() => { expect(status).toHaveTextContent('1.0 KiB / 2.0 KiB'); });
  expect(status).toHaveTextContent('512 B / unlimited');
  expect(screen.getByText('space page')).toBeVisible();
  const nav = screen.getByRole('navigation', { name: 'Cloud drive' });
  expect(within(nav).getByRole('link', { name: 'Space' })).toHaveAttribute('aria-current', 'page');
  expect(screen.getByText(/has not set up the drive yet/)).toBeVisible();
  await waitFor(() => { expect(api.openBtEvents).toHaveBeenCalledTimes(1); });
});

it('explains when the account has no drive', async () => {
  api.getBtStatus.mockResolvedValue({ enabled: false, configured: true });
  renderLayout();
  expect(await screen.findByText(/not enabled for your account/)).toBeVisible();
  expect(screen.queryByText('space page')).not.toBeInTheDocument();
  expect(api.getBtQuota).not.toHaveBeenCalled();
  expect(api.openBtEvents).not.toHaveBeenCalled();
});
