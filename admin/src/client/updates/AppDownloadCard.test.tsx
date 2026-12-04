import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { createClientDownloadLink, listAvailableClientReleases, type ClientRelease } from '../../clientReleases/clientReleaseApi';
import { AppDownloadCard } from './AppDownloadCard';
import { detectPlatform, orderReleases } from './appDownload';

vi.mock('../../clientReleases/clientReleaseApi', async (importOriginal) => {
  const original = await importOriginal<typeof import('../../clientReleases/clientReleaseApi')>();
  return { ...original, listAvailableClientReleases: vi.fn(), createClientDownloadLink: vi.fn() };
});
vi.mock('../api/apiBase', () => ({ getApiBaseUrl: () => 'https://media.example', isDesktopShell: () => false, resolveApiUrl: (path: string) => `https://media.example${path}` }));

function release(id: string, platform: ClientRelease['platform'], arch: ClientRelease['arch']): ClientRelease {
  return {
    id, platform, arch, version: '1.2.0', fileName: `TJXY-${platform}-${arch}`, size: 4096, sha256: 'a'.repeat(64), notes: '', isLatest: true,
    source: 'repository', createdAt: '2026-12-04T01:00:00Z', downloadPath: `/ClientUpdates/${id}/Download`,
  };
}

const windows = release('018f17ac-4e99-7ec5-b4fd-8f15ca9f4f11', 'windows', 'x64');
const mac = release('018f17ac-4e99-7ec5-b4fd-8f15ca9f4f12', 'macos', 'arm64');
const userAgent = navigator.userAgent;

afterEach(() => {
  delete window.tjxyUpdater;
  Object.defineProperty(navigator, 'userAgent', { configurable: true, value: userAgent });
});

it('recommends the package for this device and downloads through a short-lived link', async () => {
  Object.defineProperty(navigator, 'userAgent', { configurable: true, value: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)' });
  vi.mocked(listAvailableClientReleases).mockResolvedValue([mac, windows]);
  vi.mocked(createClientDownloadLink).mockResolvedValue({ url: `/ClientUpdates/${windows.id}/Download?Ticket=${'b'.repeat(64)}`, expiresInSeconds: 300 });
  const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => undefined);
  render(<AppDownloadCard />);
  const user = userEvent.setup();

  const recommended = await screen.findByRole('button', { name: /Download for Windows · x64/u });
  expect(screen.getByRole('button', { name: 'Download for macOS · arm64 1.2.0' })).toBeVisible();
  expect(screen.getByText('https://media.example')).toBeVisible();
  await user.click(recommended);

  await waitFor(() => { expect(click).toHaveBeenCalledTimes(1); });
  expect(createClientDownloadLink).toHaveBeenCalledWith(windows.id);
  const anchor = click.mock.contexts[0] as HTMLAnchorElement;
  expect(anchor.href).toBe(`https://media.example/ClientUpdates/${windows.id}/Download?Ticket=${'b'.repeat(64)}`);
  click.mockRestore();
});

it('stays hidden inside the native apps and when nothing is published', async () => {
  window.tjxyUpdater = { getAppInfo: vi.fn(), install: vi.fn() };
  const native = render(<AppDownloadCard />);
  expect(native.container).toBeEmptyDOMElement();
  native.unmount();
  delete window.tjxyUpdater;

  vi.mocked(listAvailableClientReleases).mockResolvedValue([]);
  const empty = render(<AppDownloadCard />);
  await waitFor(() => { expect(listAvailableClientReleases).toHaveBeenCalled(); });
  expect(empty.container).toBeEmptyDOMElement();
});

it('detects the platform and orders packages for it', () => {
  expect(detectPlatform('Mozilla/5.0 (Linux; Android 14; Pixel 8)')).toBe('android');
  expect(detectPlatform('Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)')).toBe('macos');
  expect(detectPlatform('Mozilla/5.0 (X11; Linux x86_64)')).toBe('linux');
  expect(detectPlatform('Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)')).toBe('ios');
  expect(detectPlatform('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)', 5)).toBe('ios');
  expect(detectPlatform('Mozilla/5.0 (PlayStation 5)')).toBeNull();
  const macX64 = release('018f17ac-4e99-7ec5-b4fd-8f15ca9f4f13', 'macos', 'x64');
  expect(orderReleases([windows, macX64, mac], 'macos').map((item) => item.id)).toEqual([mac.id, macX64.id, windows.id]);
});
