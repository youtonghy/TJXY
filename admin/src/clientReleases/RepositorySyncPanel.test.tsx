import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { getReleaseRepository, saveReleaseRepository, testReleaseRepository, type ReleaseRepository } from './releaseRepositoryApi';
import { RepositorySyncPanel } from './RepositorySyncPanel';

vi.mock('./releaseRepositoryApi', async (importOriginal) => {
  const original = await importOriginal<typeof import('./releaseRepositoryApi')>();
  return { ...original, getReleaseRepository: vi.fn(), saveReleaseRepository: vi.fn(), testReleaseRepository: vi.fn(), syncReleaseRepository: vi.fn(), deleteReleaseRepository: vi.fn() };
});

const empty: ReleaseRepository = {
  encryptionAvailable: true, configured: false, repositoryUrl: null, enabled: false, revision: null,
  lastCheckedAt: null, lastStatus: null, lastError: null, lastVersion: null, syncing: false,
};
const configured: ReleaseRepository = {
  ...empty, configured: true, repositoryUrl: 'https://github.com/acme/app', enabled: true, revision: 1,
  lastCheckedAt: '2026-12-04T01:00:00Z', lastStatus: 'failed', lastError: 'digest_mismatch', lastVersion: '1.2.0',
};

beforeEach(() => {
  vi.mocked(getReleaseRepository).mockReset();
  vi.mocked(saveReleaseRepository).mockReset();
  vi.mocked(testReleaseRepository).mockReset();
});

it('tests and saves a new repository with its token', async () => {
  vi.mocked(getReleaseRepository).mockResolvedValue(empty);
  vi.mocked(testReleaseRepository).mockResolvedValue({ ok: true, error: null, fullName: 'acme/app', isPrivate: true, latestVersion: '1.2.0', packages: [{ platform: 'windows', arch: 'x64', fileName: 'TJXY-1.2.0-setup-x64.exe' }] });
  vi.mocked(saveReleaseRepository).mockResolvedValue({ ...configured, lastStatus: null, lastError: null, lastCheckedAt: null });
  render(<RepositorySyncPanel onSynced={vi.fn()} />);
  const user = userEvent.setup();

  const save = screen.getByRole('button', { name: 'Save' });
  await user.type(await screen.findByLabelText(/Repository address/u), 'https://github.com/acme/app');
  expect(save).toBeDisabled();
  await user.type(screen.getByLabelText(/Access token/u), 'github_pat_1');
  await user.click(screen.getByRole('button', { name: 'Test connection' }));
  expect(await screen.findByText(/Connected to acme\/app/u)).toBeVisible();
  expect(screen.getByText(/TJXY-1.2.0-setup-x64.exe \(windows · x64\)/u)).toBeVisible();

  await user.click(save);
  await waitFor(() => {
    expect(saveReleaseRepository).toHaveBeenCalledWith({ repositoryUrl: 'https://github.com/acme/app', enabled: true, token: 'github_pat_1', revision: null });
  });
  expect(screen.getByLabelText(/Access token/u)).toHaveValue('');
});

it('shows why the last sync failed and keeps the stored token optional', async () => {
  vi.mocked(getReleaseRepository).mockResolvedValue(configured);
  render(<RepositorySyncPanel onSynced={vi.fn()} />);

  expect(await screen.findByText('A downloaded installer did not match its checksum and was discarded.')).toBeVisible();
  expect(screen.getByLabelText(/Repository address/u)).toHaveValue('https://github.com/acme/app');
  expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled();
  expect(screen.getByRole('button', { name: 'Sync now' })).toBeVisible();
});
