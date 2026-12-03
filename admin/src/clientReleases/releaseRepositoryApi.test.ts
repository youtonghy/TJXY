import { apiRequest } from '../api/httpClient';
import { getReleaseRepository, isRepositoryUrl, saveReleaseRepository, testReleaseRepository } from './releaseRepositoryApi';

vi.mock('../api/httpClient', async (importOriginal) => {
  const original = await importOriginal<typeof import('../api/httpClient')>();
  return { ...original, apiRequest: vi.fn() };
});

const requestMock = vi.mocked(apiRequest);
const stored = {
  EncryptionAvailable: true, Configured: true, RepositoryUrl: 'https://github.com/acme/app', Enabled: true, Revision: 2,
  LastCheckedAt: '2026-12-04T01:00:00Z', LastStatus: 'failed', LastError: 'something_new', LastVersion: '1.2.0', Syncing: false,
};

beforeEach(() => { requestMock.mockReset(); });

it('accepts repository web addresses only', () => {
  expect(isRepositoryUrl('https://github.com/acme/TJXY_app')).toBe(true);
  expect(isRepositoryUrl('https://git.example.com:8443/team/app.git/')).toBe(true);
  expect(isRepositoryUrl('http://github.com/acme/app')).toBe(false);
  expect(isRepositoryUrl('https://github.com/acme')).toBe(false);
  expect(isRepositoryUrl('https://github.com/acme/app/releases')).toBe(false);
});

it('keeps the stored token when the field is empty and reads unknown error codes as failures', async () => {
  requestMock.mockResolvedValueOnce(stored);
  const saved = await saveReleaseRepository({ repositoryUrl: ' https://github.com/acme/app ', enabled: true, token: '  ', revision: 2 });
  expect(requestMock).toHaveBeenCalledWith('/Admin/ClientReleases/Repository', {
    method: 'PUT', body: JSON.stringify({ RepositoryUrl: 'https://github.com/acme/app', Enabled: true, Token: null, Revision: 2 }),
  });
  expect(saved.lastError).toBe('upstream');

  requestMock.mockResolvedValueOnce({ ...stored, Token: 'leaked' });
  await expect(getReleaseRepository()).rejects.toMatchObject({ category: 'invalid-response' });
});

it('parses connection test results', async () => {
  requestMock.mockResolvedValueOnce({ Ok: true, Error: null, FullName: 'acme/app', Private: true, LatestVersion: '1.2.0', Packages: [{ Platform: 'windows', Arch: 'x64', FileName: 'TJXY-1.2.0-setup-x64.exe' }] });
  await expect(testReleaseRepository('https://github.com/acme/app', 'github_pat_1')).resolves.toMatchObject({ ok: true, fullName: 'acme/app', packages: [{ platform: 'windows' }] });
  expect(requestMock).toHaveBeenCalledWith('/Admin/ClientReleases/Repository/Test', { method: 'POST', body: JSON.stringify({ RepositoryUrl: 'https://github.com/acme/app', Token: 'github_pat_1' }) });

  requestMock.mockResolvedValueOnce({ Ok: false, Error: 'unauthorized', FullName: null, Private: null, LatestVersion: null, Packages: [] });
  await expect(testReleaseRepository('https://github.com/acme/app', '')).resolves.toMatchObject({ ok: false, error: 'unauthorized' });
});
