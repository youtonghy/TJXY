/* eslint-disable react-hooks/set-state-in-effect */
import { Alert, Button, Card, Chip, Input, Label, Switch, TextField } from '@heroui/react';
import { CloudDownload, PlugZap, Save, Trash2 } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type SyntheticEvent } from 'react';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { useTranslate } from '../settings/i18n';
import {
  deleteReleaseRepository,
  getReleaseRepository,
  isRepositoryUrl,
  saveReleaseRepository,
  syncReleaseRepository,
  testReleaseRepository,
  type ReleaseRepository,
  type RepositoryErrorCode,
  type RepositoryProbe,
} from './releaseRepositoryApi';

const POLL_INTERVAL_MS = 3_000;
type Translate = ReturnType<typeof useTranslate>;

/** Settings for importing client packages from a private GitHub release repository. */
export function RepositorySyncPanel({ onSynced }: { onSynced: () => void }) {
  const tr = useTranslate();
  const [repository, setRepository] = useState<ReleaseRepository | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [url, setUrl] = useState('');
  const [token, setToken] = useState('');
  const [enabled, setEnabled] = useState(true);
  const [pending, setPending] = useState<'save' | 'test' | 'sync' | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [probe, setProbe] = useState<RepositoryProbe | null>(null);
  const [removing, setRemoving] = useState(false);
  const wasSyncing = useRef(false);
  // Kept in a ref so a new callback from the parent does not reload the form and drop edits.
  const syncedRef = useRef(onSynced);
  useEffect(() => { syncedRef.current = onSynced; }, [onSynced]);

  const apply = useCallback((next: ReleaseRepository) => {
    setRepository(next);
    if (wasSyncing.current && !next.syncing) syncedRef.current();
    wasSyncing.current = next.syncing;
  }, []);

  const load = useCallback(async (signal?: AbortSignal) => {
    try {
      const next = await getReleaseRepository(signal);
      setLoadFailed(false);
      apply(next);
      return next;
    } catch (reason) {
      if (signal?.aborted !== true) setLoadFailed(true);
      throw reason;
    }
  }, [apply]);

  useEffect(() => {
    const controller = new AbortController();
    load(controller.signal).then((next) => {
      setUrl(next.repositoryUrl ?? '');
      setEnabled(next.configured ? next.enabled : true);
    }).catch(() => undefined);
    return () => { controller.abort(); };
  }, [load]);

  const syncing = repository?.syncing === true;
  useEffect(() => {
    if (!syncing) return undefined;
    const timer = window.setInterval(() => { load().catch(() => undefined); }, POLL_INTERVAL_MS);
    return () => { window.clearInterval(timer); };
  }, [load, syncing]);

  const urlValid = isRepositoryUrl(url);
  const needsToken = repository?.configured !== true || (repository.repositoryUrl !== null && hostOf(repository.repositoryUrl) !== hostOf(url));
  const canSave = urlValid && (!needsToken || token.trim().length > 0) && repository?.encryptionAvailable === true;

  const save = async (event: SyntheticEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    if (!canSave || pending !== null) return;
    setPending('save'); setFailure(null);
    try {
      const next = await saveReleaseRepository({ repositoryUrl: url, enabled, token, revision: repository.revision });
      setToken(''); setUrl(next.repositoryUrl ?? url);
      // Saving an enabled repository starts a sync on the server; poll until it finishes.
      apply({ ...next, syncing: next.syncing || next.enabled });
      if (next.enabled) wasSyncing.current = true;
    } catch (reason) {
      const status = typeof reason === 'object' && reason !== null && 'status' in reason ? reason.status : 0;
      setFailure(status === 409 ? tr('The settings changed elsewhere. Reload the page and try again.', '设置已在其他地方被修改，请刷新页面后重试。') : tr('The settings could not be saved. Check the repository address and access token.', '无法保存设置，请检查仓库地址和访问令牌。'));
    } finally { setPending(null); }
  };

  const test = async () => {
    if (!urlValid || pending !== null) return;
    setPending('test'); setFailure(null); setProbe(null);
    try { setProbe(await testReleaseRepository(url, token)); }
    catch { setFailure(tr('The connection could not be tested. Enter an access token for this repository.', '无法测试连接，请为该仓库填写访问令牌。')); }
    finally { setPending(null); }
  };

  const syncNow = async () => {
    if (pending !== null) return;
    setPending('sync'); setFailure(null);
    try {
      await syncReleaseRepository();
      wasSyncing.current = true;
      await load();
    } catch { setFailure(tr('Synchronization could not be started. Save and enable the repository first.', '无法开始同步，请先保存并启用仓库。')); }
    finally { setPending(null); }
  };

  const remove = async () => {
    if (repository?.revision == null) return;
    setRemoving(true);
    try {
      await deleteReleaseRepository(repository.revision);
      setUrl(''); setToken(''); setEnabled(true); setProbe(null);
      await load();
    } finally { setRemoving(false); }
  };

  return (
    <Card>
      <Card.Header>
        <Card.Title>{tr('Repository sync', '仓库同步')}</Card.Title>
        <Card.Description>{tr('Import installers from the latest published release of a private GitHub repository. Clients download them from this server, and the access token never leaves it.', '从私有 GitHub 仓库最新发布的 Release 导入安装包。客户端从本服务器下载，访问令牌不会离开服务器。')}</Card.Description>
      </Card.Header>
      <Card.Content className="space-y-4">
        {loadFailed && <Alert role="alert" status="danger"><Alert.Content><Alert.Title>{tr('Repository settings could not be loaded', '无法加载仓库设置')}</Alert.Title></Alert.Content></Alert>}
        {repository !== null && !repository.encryptionAvailable && <Alert status="warning"><Alert.Content><Alert.Title>{tr('Credential encryption is not configured', '未配置凭据加密')}</Alert.Title><Alert.Description>{tr('Configure the credential keyring on the server before saving an access token.', '请先在服务器上配置凭据密钥，再保存访问令牌。')}</Alert.Description></Alert.Content></Alert>}
        {repository?.configured === true && <RepositoryStatus repository={repository} tr={tr} />}
        <form className="space-y-4" id="client-release-repository" onSubmit={(event) => { void save(event); }}>
          <div className="grid gap-4 md:grid-cols-2">
            <TextField fullWidth isDisabled={pending !== null} isInvalid={url.trim().length > 0 && !urlValid} isRequired>
              <Label>{tr('Repository address', '仓库地址')}</Label>
              <Input maxLength={2048} placeholder="https://github.com/owner/repository" value={url} onChange={(event) => { setUrl(event.currentTarget.value); setProbe(null); }} />
            </TextField>
            <TextField fullWidth isDisabled={pending !== null} isRequired={needsToken}>
              <Label>{tr('Access token', '访问令牌')}</Label>
              <Input autoComplete="off" maxLength={1024} placeholder={needsToken ? 'github_pat_…' : tr('Saved. Leave empty to keep it.', '已保存，留空则保持不变。')} type="password" value={token} onChange={(event) => { setToken(event.currentTarget.value); setProbe(null); }} />
            </TextField>
          </div>
          <p className="text-xs text-muted">{tr('Use a fine-grained token with read-only access to the repository contents. Only published releases are imported; drafts and pre-releases are skipped.', '请使用仅对该仓库内容有只读权限的细粒度令牌。只导入已发布的 Release，草稿和预发布会被跳过。')}</p>
          <Switch isDisabled={pending !== null} isSelected={enabled} onChange={setEnabled}>
            <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control><span><span className="block text-sm font-medium">{tr('Sync automatically', '自动同步')}</span><span className="block text-xs text-muted">{tr('Checks every 6 hours and when apps look for updates, at most every 10 minutes.', '每 6 小时检查一次，App 检查更新时也会触发，最多每 10 分钟一次。')}</span></span></Switch.Content>
          </Switch>
        </form>
        {probe !== null && <ProbeResult probe={probe} tr={tr} />}
        {failure !== null && <Alert role="alert" status="danger"><Alert.Content><Alert.Title>{failure}</Alert.Title></Alert.Content></Alert>}
        <div className="flex flex-wrap gap-2">
          <Button form="client-release-repository" isDisabled={!canSave} isPending={pending === 'save'} type="submit"><Save className="size-4" />{tr('Save', '保存')}</Button>
          <Button isDisabled={!urlValid || (needsToken && token.trim().length === 0)} isPending={pending === 'test'} onPress={() => { void test(); }} variant="secondary"><PlugZap className="size-4" />{tr('Test connection', '测试连接')}</Button>
          {repository?.configured === true && repository.enabled && <Button isDisabled={syncing} isPending={pending === 'sync' || syncing} onPress={() => { void syncNow(); }} variant="secondary"><CloudDownload className="size-4" />{syncing ? tr('Syncing…', '正在同步…') : tr('Sync now', '立即同步')}</Button>}
          {repository?.configured === true && (
            <ConfirmDialog
              confirmLabel={tr('Remove', '移除')}
              description={tr('Stop syncing from this repository and delete the stored access token. Imported releases stay available.', '停止从该仓库同步并删除已保存的访问令牌。已导入的版本仍然可用。')}
              errorDescription={tr('The settings were not removed. Reload and try again.', '设置未移除，请刷新后重试。')}
              isPending={removing}
              onConfirm={remove}
              title={tr('Remove repository sync?', '移除仓库同步？')}
              trigger={<Button variant="ghost"><Trash2 className="size-4 text-danger" />{tr('Remove', '移除')}</Button>}
            />
          )}
        </div>
      </Card.Content>
    </Card>
  );
}

function RepositoryStatus({ repository, tr }: { repository: ReleaseRepository; tr: Translate }) {
  const failed = repository.lastStatus === 'failed';
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm" role="status">
      {repository.syncing ? <Chip color="accent" size="sm" variant="soft">{tr('Syncing', '同步中')}</Chip>
        : repository.lastStatus === null ? <Chip size="sm" variant="soft">{tr('Not synced yet', '尚未同步')}</Chip>
          : failed ? <Chip color="danger" size="sm" variant="soft">{tr('Last sync failed', '上次同步失败')}</Chip>
            : <Chip color="success" size="sm" variant="soft">{tr('Synced', '已同步')}</Chip>}
      {!repository.enabled && <Chip size="sm" variant="soft">{tr('Paused', '已暂停')}</Chip>}
      {repository.lastVersion !== null && <span className="text-muted">{tr('Repository version', '仓库版本')} {repository.lastVersion}</span>}
      {repository.lastCheckedAt !== null && <span className="text-muted">· {tr('Checked', '检查于')} {new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(repository.lastCheckedAt))}</span>}
      {failed && repository.lastError !== null && <span className="basis-full text-danger">{errorMessage(repository.lastError, tr)}</span>}
    </div>
  );
}

function ProbeResult({ probe, tr }: { probe: RepositoryProbe; tr: Translate }) {
  if (!probe.ok) {
    return <Alert role="alert" status="danger"><Alert.Content><Alert.Title>{tr('Connection failed', '连接失败')}</Alert.Title><Alert.Description>{errorMessage(probe.error ?? 'upstream', tr)}</Alert.Description></Alert.Content></Alert>;
  }
  return (
    <Alert status="success">
      <Alert.Content>
        <Alert.Title>{tr('Connected to', '已连接')} {probe.fullName}{probe.isPrivate === true ? ` · ${tr('private', '私有')}` : ''}</Alert.Title>
        <Alert.Description>
          {probe.latestVersion === null ? tr('The repository has no published release yet.', '该仓库还没有已发布的 Release。')
            : probe.packages.length === 0 ? `${tr('Latest release', '最新 Release')} ${probe.latestVersion} · ${tr('no installer matched a platform', '没有匹配任何平台的安装包')}`
              : <>{tr('Latest release', '最新 Release')} {probe.latestVersion}: {probe.packages.map((item) => `${item.fileName} (${item.platform} · ${item.arch})`).join(', ')}</>}
        </Alert.Description>
      </Alert.Content>
    </Alert>
  );
}

function errorMessage(code: RepositoryErrorCode, tr: Translate): string {
  switch (code) {
    case 'unauthorized': return tr('The repository rejected the access token.', '仓库拒绝了该访问令牌。');
    case 'not_found': return tr('The repository was not found, or the token cannot access it.', '找不到该仓库，或令牌无权访问。');
    case 'rate_limited': return tr('Access was denied or the API rate limit was reached. Check the token permissions and try again later.', '访问被拒绝或已达 API 速率上限，请检查令牌权限并稍后重试。');
    case 'network': return tr('The repository could not be reached.', '无法连接到仓库。');
    case 'no_release': return tr('The repository has no published release.', '该仓库没有已发布的 Release。');
    case 'invalid_version': return tr('The latest release tag is not a version such as v1.2.0.', '最新 Release 的标签不是 v1.2.0 这样的版本号。');
    case 'no_packages': return tr('The latest release has no installer for a supported platform.', '最新 Release 中没有受支持平台的安装包。');
    case 'size_mismatch': return tr('A downloaded installer did not match its expected size and was discarded.', '下载的安装包大小与预期不符，已丢弃。');
    case 'digest_mismatch': return tr('A downloaded installer did not match its checksum and was discarded.', '下载的安装包校验和不匹配，已丢弃。');
    case 'credential': return tr('The stored access token could not be used. Enter it again.', '无法使用已保存的访问令牌，请重新填写。');
    case 'encryption_unavailable': return tr('Credential encryption is not configured on the server.', '服务器未配置凭据加密。');
    case 'invalid_repository': return tr('The repository address is not valid.', '仓库地址无效。');
    case 'storage': return tr('The installer could not be stored on the server.', '无法在服务器上保存安装包。');
    case 'not_configured': return tr('No repository is configured.', '尚未配置仓库。');
    case 'disabled': return tr('Repository sync is paused.', '仓库同步已暂停。');
    case 'upstream': return tr('The repository returned an unexpected response.', '仓库返回了无法识别的响应。');
  }
}

function hostOf(value: string): string | null {
  try { return new URL(value.trim()).host.toLowerCase(); } catch { return null; }
}
