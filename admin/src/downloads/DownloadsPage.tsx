import { Alert, Button, Checkbox, ProgressBar, Table, Tabs, Tooltip } from '@heroui/react';
import { Download, HardDriveDownload, Pencil, Plus, RefreshCw, Server, Trash2, Users } from 'lucide-react';
import { useLogoutIfAccessDenied, useNotify } from 'ra-core';
import { useCallback, useEffect, useState, type Key } from 'react';

import { listLibraries, type LibraryOption } from '../libraries/libraryApi';
import { useTranslate } from '../settings/i18n';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { PageHeader } from '../ui/PageHeader';
import { StatusChip, type StatusTone } from '../ui/StatusChip';
import { PageError } from '../ui/SystemPages';
import { useAuthoritativeLoad } from '../ui/useAuthoritativeLoad';
import { AddTorrentDialog } from './AddTorrentDialog';
import { BtSpacePanel } from './BtSpacePanel';
import { DownloadClientDialog } from './DownloadClientDialog';
import {
  deleteDownloadClient,
  deleteDownloadTask,
  listDownloadClients,
  listDownloadTasks,
  type DownloadClient,
  type DownloadClientList,
  type DownloadTask,
  type DownloadTaskState,
} from './downloadApi';

const POLL_INTERVAL_MS = 5_000;
type Tab = 'tasks' | 'clients' | 'bt';
interface Snapshot { clients: DownloadClientList; tasks: DownloadTask[]; libraries: LibraryOption[] }
type LoadResult = { snapshot: Snapshot } | { error: unknown };
type Translate = (english: string, chinese?: string) => string;

const stateTones: Record<DownloadTaskState, StatusTone> = {
  Downloading: 'accent',
  Completed: 'success',
  Failed: 'danger',
  Missing: 'warning',
};

export function DownloadsPage() {
  const tr = useTranslate();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [tab, setTab] = useState<Tab>('tasks');
  const [addOpen, setAddOpen] = useState(false);
  const [editing, setEditing] = useState<DownloadClient | null | undefined>(undefined);

  const prepare = useCallback(async (result: LoadResult) => {
    if ('snapshot' in result) return () => { setSnapshot(result.snapshot); setError(null); };
    if (await logoutIfAccessDenied(result.error)) return () => undefined;
    return () => { setError(result.error); };
  }, [logoutIfAccessDenied]);

  const { loading, refreshWhenIdle, reload } = useAuthoritativeLoad(fetchSnapshot, prepare);

  useEffect(() => {
    const timer = window.setInterval(() => {
      void refreshWhenIdle().catch(() => undefined);
    }, POLL_INTERVAL_MS);
    return () => { window.clearInterval(timer); };
  }, [refreshWhenIdle]);

  const encryptionAvailable = snapshot?.clients.encryptionAvailable ?? true;
  const hasEnabledClient = snapshot?.clients.items.some((client) => client.enabled) ?? false;

  return (
    <div className="space-y-6">
      <PageHeader
        actions={(
          <div className="flex gap-2">
            <Tooltip>
              <Button aria-label={tr('Reload downloads', '刷新下载')} isIconOnly isPending={loading} onPress={() => { void reload(); }} size="sm" variant="ghost">
                <RefreshCw aria-hidden="true" className="size-4" />
              </Button>
              <Tooltip.Content>{tr('Reload downloads', '刷新下载')}</Tooltip.Content>
            </Tooltip>
            <Button isDisabled={!hasEnabledClient || !encryptionAvailable} onPress={() => { setAddOpen(true); }} size="sm">
              <Plus aria-hidden="true" className="size-4" />{tr('Add torrent', '添加种子')}
            </Button>
          </div>
        )}
        description={tr('Send torrents to Transmission or qBittorrent, save them into a library folder, and scan them into the library when they finish.', '把种子发送到 Transmission 或 qBittorrent，保存到媒体库文件夹，下载完成后自动扫描入库。')}
        title={tr('Downloads', '下载')}
      />
      {!encryptionAvailable && (
        <Alert role="alert" status="danger">
          <Alert.Content>
            <Alert.Title>{tr('Credential encryption is unavailable', '凭据加密不可用')}</Alert.Title>
            <Alert.Description>{tr('Configure TJXY_CREDENTIAL_KEYRING before adding downloaders.', '添加下载器前，请先配置 TJXY_CREDENTIAL_KEYRING。')}</Alert.Description>
          </Alert.Content>
        </Alert>
      )}
      {snapshot === null ? (
        error !== null ? <PageError error={error} headingLevel={2} onRetry={() => { void reload(); }} /> : null
      ) : (
        <Tabs aria-label={tr('Downloads', '下载')} className="gap-5" onSelectionChange={(key: Key) => { setTab(key === 'clients' || key === 'bt' ? key : 'tasks'); }} selectedKey={tab}>
          <Tabs.ListContainer className="w-full sm:w-fit">
            <Tabs.List className="grid w-full grid-cols-3 sm:min-w-[30rem]">
              <Tabs.Tab className="h-10 gap-2 whitespace-nowrap px-4" id="tasks">
                <HardDriveDownload aria-hidden="true" className="size-4" />{tr('Download tasks', '下载任务')}<Tabs.Indicator />
              </Tabs.Tab>
              <Tabs.Tab className="h-10 gap-2 whitespace-nowrap px-4" id="clients">
                <Server aria-hidden="true" className="size-4" />{tr('Downloaders', '下载器')}<Tabs.Indicator />
              </Tabs.Tab>
              <Tabs.Tab className="h-10 gap-2 whitespace-nowrap px-4" id="bt">
                <Users aria-hidden="true" className="size-4" />{tr('BT space', 'BT 空间')}<Tabs.Indicator />
              </Tabs.Tab>
            </Tabs.List>
          </Tabs.ListContainer>
          <Tabs.Panel className="mt-0 p-0" id={tab} key={tab}>
            {tab === 'tasks'
              ? <TaskTable onChanged={() => { void reload(); }} snapshot={snapshot} />
              : tab === 'bt'
                ? <BtSpacePanel clients={snapshot.clients.items} />
                : <ClientList clients={snapshot.clients.items} encryptionAvailable={encryptionAvailable} onAdd={() => { setEditing(null); }} onChanged={() => { void reload(); }} onEdit={setEditing} />}
          </Tabs.Panel>
        </Tabs>
      )}
      {addOpen && snapshot !== null && (
        <AddTorrentDialog
          clients={snapshot.clients.items}
          isOpen
          libraries={snapshot.libraries}
          onAdded={() => { setAddOpen(false); setTab('tasks'); void reload(); }}
          onClose={() => { setAddOpen(false); }}
        />
      )}
      {editing !== undefined && (
        <DownloadClientDialog
          client={editing}
          isOpen
          key={editing?.id ?? 'new'}
          onClose={() => { setEditing(undefined); }}
          onSaved={() => { setEditing(undefined); void reload(); }}
        />
      )}
    </div>
  );
}

function TaskTable({ snapshot, onChanged }: { snapshot: Snapshot; onChanged: () => void }) {
  const tr = useTranslate();
  const clientNames = new Map(snapshot.clients.items.map((client) => [client.id, client.name]));
  const libraryNames = new Map(snapshot.libraries.map((library) => [library.id, library.name]));
  if (snapshot.tasks.length === 0) {
    return (
      <div className="rounded-lg border border-dashed border-border p-8 text-center text-sm text-muted">
        <Download aria-hidden="true" className="mx-auto mb-2 size-6" />
        {tr('No downloads yet. Add a downloader, then add a torrent.', '还没有下载任务。先添加下载器，再添加种子。')}
      </div>
    );
  }
  return (
    <Table variant="secondary">
      <Table.ScrollContainer className="overflow-auto">
        <Table.Content aria-label={tr('Download tasks', '下载任务')} className="min-w-[56rem] table-fixed">
          <Table.Header>
            <Table.Column isRowHeader>{tr('Name', '名称')}</Table.Column>
            <Table.Column>{tr('Saved to', '保存位置')}</Table.Column>
            <Table.Column className="w-56">{tr('Progress', '进度')}</Table.Column>
            <Table.Column>{tr('Status', '状态')}</Table.Column>
            <Table.Column className="w-16 text-right">{tr('Actions', '操作')}</Table.Column>
          </Table.Header>
          <Table.Body>
            {snapshot.tasks.map((task) => (
              <Table.Row id={task.id} key={task.id}>
                <Table.Cell>
                  <p className="break-words font-medium">{task.name}</p>
                  <p className="text-xs text-muted">{clientNames.get(task.clientId) ?? tr('Unknown downloader', '未知下载器')}</p>
                </Table.Cell>
                <Table.Cell>
                  <p>{libraryNames.get(task.libraryId) ?? tr('Unknown library', '未知媒体库')}</p>
                  {task.relativePath.length > 0 && <p className="break-all text-xs text-muted">{task.relativePath}</p>}
                </Table.Cell>
                <Table.Cell>
                  <ProgressBar aria-label={`${task.name} ${tr('progress', '进度')}`} color={task.state === 'Completed' ? 'success' : 'accent'} size="sm" value={task.progress * 100}>
                    <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
                  </ProgressBar>
                  <p className="mt-1 text-xs tabular-nums text-muted">
                    {`${String(Math.floor(task.progress * 1000) / 10)}%`}
                    {task.totalSize > 0 && ` · ${formatBytes(task.totalSize)}`}
                    {task.state === 'Downloading' && task.downloadRate > 0 && ` · ${formatBytes(task.downloadRate)}/s`}
                  </p>
                </Table.Cell>
                <Table.Cell>
                  <StatusChip tone={stateTones[task.state]}>{stateLabel(task.state, tr)}</StatusChip>
                  {task.problem !== null && <p className="mt-1 text-xs text-danger">{problemLabel(task.problem, tr)}</p>}
                  {task.state === 'Completed' && <p className="mt-1 text-xs text-muted">{tr('Library scan queued', '已排队扫描入库')}</p>}
                </Table.Cell>
                <Table.Cell>
                  <div className="flex justify-end"><DeleteTaskButton onDeleted={onChanged} task={task} /></div>
                </Table.Cell>
              </Table.Row>
            ))}
          </Table.Body>
        </Table.Content>
      </Table.ScrollContainer>
    </Table>
  );
}

function DeleteTaskButton({ task, onDeleted }: { task: DownloadTask; onDeleted: () => void }) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [removeFromClient, setRemoveFromClient] = useState(false);
  const [pending, setPending] = useState(false);
  const confirm = async () => {
    setPending(true);
    try {
      await deleteDownloadTask(task.id, removeFromClient);
      notify(tr('Download record removed.', '下载记录已移除。'), { type: 'success' });
      onDeleted();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      throw failure;
    } finally {
      setPending(false);
    }
  };
  return (
    <ConfirmDialog
      confirmLabel={tr('Remove', '移除')}
      description={(
        <div className="space-y-3">
          <p>{tr('Stop tracking this download in TJXY. Downloaded files are never deleted.', '在 TJXY 中停止跟踪该下载。已下载的文件不会被删除。')}</p>
          <Checkbox isSelected={removeFromClient} onChange={setRemoveFromClient}>
            <Checkbox.Content><Checkbox.Control><Checkbox.Indicator /></Checkbox.Control>{tr('Also remove the torrent from the downloader (keeps files)', '同时从下载器中移除种子（保留文件）')}</Checkbox.Content>
          </Checkbox>
        </div>
      )}
      errorDescription={tr('The downloader could not be reached or the record changed. Reload and try again.', '无法连接下载器或记录已变化，请刷新后重试。')}
      isPending={pending}
      onConfirm={confirm}
      title={tr('Remove download record?', '移除下载记录？')}
      trigger={(
        <Button aria-label={`${tr('Remove', '移除')} ${task.name}`} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}

function ClientList({
  clients,
  encryptionAvailable,
  onAdd,
  onChanged,
  onEdit,
}: {
  clients: DownloadClient[];
  encryptionAvailable: boolean;
  onAdd: () => void;
  onChanged: () => void;
  onEdit: (client: DownloadClient) => void;
}) {
  const tr = useTranslate();
  return (
    <section className="space-y-4">
      <div className="flex justify-end">
        <Button isDisabled={!encryptionAvailable} onPress={onAdd} size="sm" variant="secondary">
          <Plus aria-hidden="true" className="size-4" />{tr('Add downloader', '添加下载器')}
        </Button>
      </div>
      {clients.length === 0 ? (
        <div className="rounded-lg border border-dashed border-border p-8 text-center text-sm text-muted">
          {tr('No downloaders configured.', '尚未配置下载器。')}
        </div>
      ) : (
        <ul className="divide-y divide-border rounded-lg border border-border">
          {clients.map((client) => (
            <li className="flex flex-wrap items-center justify-between gap-3 p-4" key={client.id}>
              <div className="min-w-0">
                <p className="font-medium">{client.name}</p>
                <p className="break-all text-sm text-muted">{client.kind === 'QBittorrent' ? 'qBittorrent' : 'Transmission'} · {client.baseUrl}</p>
                {client.serverPathPrefix !== null && client.clientPathPrefix !== null && (
                  <p className="break-all text-xs text-muted">{client.serverPathPrefix} → {client.clientPathPrefix}</p>
                )}
              </div>
              <div className="flex items-center gap-2">
                <StatusChip tone={client.enabled ? 'success' : 'neutral'}>{client.enabled ? tr('Enabled', '已启用') : tr('Disabled', '已停用')}</StatusChip>
                <Button aria-label={`${tr('Edit', '编辑')} ${client.name}`} isDisabled={!encryptionAvailable} isIconOnly onPress={() => { onEdit(client); }} size="sm" variant="ghost">
                  <Pencil aria-hidden="true" className="size-4" />
                </Button>
                <DeleteClientButton client={client} onDeleted={onChanged} />
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DeleteClientButton({ client, onDeleted }: { client: DownloadClient; onDeleted: () => void }) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [pending, setPending] = useState(false);
  const confirm = async () => {
    setPending(true);
    try {
      await deleteDownloadClient(client.id, client.revision);
      notify(tr('Downloader removed.', '下载器已移除。'), { type: 'success' });
      onDeleted();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      throw failure;
    } finally {
      setPending(false);
    }
  };
  return (
    <ConfirmDialog
      confirmLabel={tr('Remove', '移除')}
      description={tr('Remove this downloader and its download records from TJXY. Torrents and files in the downloader are not touched.', '从 TJXY 中移除该下载器及其下载记录。下载器中的种子和文件不受影响。')}
      errorDescription={tr('The downloader changed elsewhere. Reload and try again.', '下载器已在其他位置修改，请刷新后重试。')}
      isPending={pending}
      onConfirm={confirm}
      title={tr('Remove downloader?', '移除下载器？')}
      trigger={(
        <Button aria-label={`${tr('Remove', '移除')} ${client.name}`} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}

function stateLabel(state: DownloadTaskState, tr: Translate): string {
  const labels: Record<DownloadTaskState, [string, string]> = {
    Downloading: ['Downloading', '下载中'],
    Completed: ['Completed', '已完成'],
    Failed: ['Import failed', '入库失败'],
    Missing: ['Removed', '已移除'],
  };
  return tr(...labels[state]);
}

function problemLabel(problem: string, tr: Translate): string {
  const labels: Record<string, [string, string]> = {
    Unreachable: ['Downloader offline', '下载器离线'],
    AuthenticationFailed: ['Downloader rejected the credentials', '下载器认证失败'],
    InvalidResponse: ['Unexpected downloader response', '下载器返回异常'],
    ClientDisabled: ['Downloader disabled', '下载器已停用'],
    TorrentError: ['The downloader reported an error', '下载器报告了错误'],
    RemovedFromClient: ['Removed from the downloader', '已在下载器中移除'],
    PathUnavailable: ['TJXY cannot see the download folder; check the path mapping', 'TJXY 看不到下载目录，请检查路径映射'],
    LibraryUnavailable: ['The library folder is unavailable', '媒体库文件夹不可用'],
  };
  const label = labels[problem];
  return label === undefined ? problem : tr(...label);
}

function formatBytes(value: number): string {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toFixed(unit === 0 ? 0 : 1)} ${units[unit] ?? 'B'}`;
}

async function fetchSnapshot(signal: AbortSignal): Promise<LoadResult> {
  try {
    const [clients, tasks, libraries] = await Promise.all([
      listDownloadClients(signal),
      listDownloadTasks(signal),
      listLibraries(signal),
    ]);
    return { snapshot: { clients, tasks, libraries } };
  } catch (error: unknown) {
    return { error };
  }
}
