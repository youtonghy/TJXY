import { Alert, Button, Input, Label, ListBox, Modal, ProgressBar, SearchField, Select, Table, TextField, Tooltip } from '@heroui/react';
import { FolderOpen, Gauge, Pause, Play, RefreshCw, Trash2, UserMinus } from 'lucide-react';
import { useLogoutIfAccessDenied, useNotify } from 'ra-core';
import { useCallback, useMemo, useState } from 'react';

import { ApiError } from '../api/httpClient';
import { useTranslate } from '../settings/i18n';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { StatusChip } from '../ui/StatusChip';
import { PageError } from '../ui/SystemPages';
import {
  btStates,
  listBtSpaceTorrents,
  openBtAdminEvents,
  removeBtSpaceOwner,
  removeBtSpaceTorrent,
  setBtSpaceLimits,
  setBtSpacePaused,
  withAdminLive,
  type BtSpaceOwner,
  type BtSpaceTorrent,
  type BtState,
} from './btAdminApi';
import { formatBytes, formatPercent, formatRate, KIB, parseUnitText, toUnitText } from './btFormat';
import { problemLabel, stateLabel, torrentStatus } from './btLabels';
import { useBtLive } from './btLive';
import { useBtLoad } from './useBtLoad';

const POLL_MS = 5_000;
/** While live updates arrive, the list itself only needs an occasional refresh. */
const LIVE_POLL_MS = 30_000;
const ALL = 'all';

export function BtTorrentsPanel({ initialUserId, onShowFiles }: { initialUserId: string; onShowFiles: (id: string) => void }) {
  const tr = useTranslate();
  const [state, setState] = useState<BtState | ''>('');
  const [search, setSearch] = useState('');
  const [userId, setUserId] = useState(initialUserId);
  const [limitsFor, setLimitsFor] = useState<BtSpaceTorrent | null>(null);
  const fetcher = useCallback(
    (signal: AbortSignal) => listBtSpaceTorrents({ state, userId, search }, signal),
    [state, userId, search],
  );
  const live = useBtLive(openBtAdminEvents);
  const { value: listed, error, loading, reload } = useBtLoad(fetcher, live.connected ? LIVE_POLL_MS : POLL_MS);
  const torrents = useMemo(() => {
    if (listed === null || live.snapshot === null) return listed;
    const byId = new Map(live.snapshot.torrents.map((item) => [item.id, item]));
    return listed.map((torrent) => withAdminLive(torrent, byId.get(torrent.id)));
  }, [listed, live.snapshot]);
  const refresh = () => { void reload(); };
  const filteredUser = userId === '' ? undefined : torrents?.flatMap((torrent) => torrent.owners).find((owner) => owner.userId === userId);

  return (
    <section className="space-y-4">
      <div className="flex flex-wrap items-end gap-3">
        <SearchField aria-label={tr('Search torrents', '搜索种子')} className="w-full sm:w-72" onChange={setSearch} value={search}>
          <SearchField.Group>
            <SearchField.SearchIcon />
            <SearchField.Input placeholder={tr('Name or hash', '名称或哈希')} />
            <SearchField.ClearButton />
          </SearchField.Group>
        </SearchField>
        <Select
          aria-label={tr('Status', '状态')}
          className="w-44"
          onChange={(key) => { setState(btStates.find((item) => item === key) ?? ''); }}
          value={state === '' ? ALL : state}
        >
          <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
          <Select.Popover>
            <ListBox>
              <ListBox.Item id={ALL} textValue={tr('All states', '全部状态')}>{tr('All states', '全部状态')}<ListBox.ItemIndicator /></ListBox.Item>
              {btStates.map((item) => (
                <ListBox.Item id={item} key={item} textValue={stateLabel(item, tr)}>{stateLabel(item, tr)}<ListBox.ItemIndicator /></ListBox.Item>
              ))}
            </ListBox>
          </Select.Popover>
        </Select>
        {userId !== '' && (
          <Button onPress={() => { setUserId(''); }} size="sm" variant="secondary">
            {`${tr('Owner', '持有者')}: ${filteredUser?.username ?? userId.slice(0, 8)} ×`}
          </Button>
        )}
        <Tooltip>
          <Button aria-label={tr('Reload', '刷新')} className="ml-auto" isIconOnly isPending={loading} onPress={refresh} size="sm" variant="ghost">
            <RefreshCw aria-hidden="true" className="size-4" />
          </Button>
          <Tooltip.Content>{tr('Reload', '刷新')}</Tooltip.Content>
        </Tooltip>
      </div>
      {torrents === null ? (
        error !== null && <PageError error={error} headingLevel={2} onRetry={refresh} />
      ) : torrents.length === 0 ? (
        <div className="rounded-lg border border-dashed border-border p-8 text-center text-sm text-muted">
          {tr('No torrents match.', '没有符合条件的种子。')}
        </div>
      ) : (
        <Table variant="secondary">
          <Table.ScrollContainer className="overflow-auto">
            <Table.Content aria-label={tr('BT download tasks', 'BT 下载任务')} className="min-w-[64rem] table-fixed">
              <Table.Header>
                <Table.Column isRowHeader>{tr('Name', '名称')}</Table.Column>
                <Table.Column className="w-56">{tr('Progress', '进度')}</Table.Column>
                <Table.Column className="w-44">{tr('Transfer', '传输')}</Table.Column>
                <Table.Column className="w-48">{tr('Owners', '持有者')}</Table.Column>
                <Table.Column className="w-40">{tr('Status', '状态')}</Table.Column>
                <Table.Column className="w-44 text-right">{tr('Actions', '操作')}</Table.Column>
              </Table.Header>
              <Table.Body>
                {torrents.map((torrent) => (
                  <TorrentRow
                    key={torrent.id}
                    onChanged={refresh}
                    onEditLimits={() => { setLimitsFor(torrent); }}
                    onShowFiles={() => { onShowFiles(torrent.id); }}
                    torrent={torrent}
                  />
                ))}
              </Table.Body>
            </Table.Content>
          </Table.ScrollContainer>
        </Table>
      )}
      {limitsFor !== null && (
        <LimitsDialog
          onClose={() => { setLimitsFor(null); }}
          onSaved={() => { setLimitsFor(null); refresh(); }}
          torrent={limitsFor}
        />
      )}
    </section>
  );
}

function TorrentRow({
  torrent,
  onChanged,
  onEditLimits,
  onShowFiles,
}: {
  torrent: BtSpaceTorrent;
  onChanged: () => void;
  onEditLimits: () => void;
  onShowFiles: () => void;
}) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [pending, setPending] = useState(false);
  const status = torrentStatus(torrent, tr);
  const downloading = torrent.state === 'Downloading';
  const togglePause = async () => {
    setPending(true);
    try {
      await setBtSpacePaused(torrent.id, !torrent.paused);
      onChanged();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      notify(controlFailure(failure, tr), { type: 'error' });
    } finally {
      setPending(false);
    }
  };
  const limits = [
    torrent.downloadLimit === null ? null : `↓ ${formatRate(torrent.downloadLimit)}`,
    torrent.uploadLimit === null ? null : `↑ ${formatRate(torrent.uploadLimit)}`,
  ].filter((item) => item !== null);
  return (
    <Table.Row id={torrent.id}>
      <Table.Cell>
        <p className="break-words font-medium">{torrent.name}</p>
        <p className="break-all font-mono text-xs text-muted">{torrent.infoHash}</p>
      </Table.Cell>
      <Table.Cell>
        <ProgressBar aria-label={`${torrent.name} ${tr('progress', '进度')}`} color={torrent.state === 'Completed' ? 'success' : 'accent'} size="sm" value={torrent.progress * 100}>
          <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
        </ProgressBar>
        <p className="mt-1 text-xs tabular-nums text-muted">
          {formatPercent(torrent.progress)}
          {torrent.totalSize > 0 && ` · ${formatBytes(torrent.totalSize)}`}
          {torrent.sequential && ` · ${tr('in order', '顺序下载')}`}
        </p>
      </Table.Cell>
      <Table.Cell>
        <p className="text-xs tabular-nums">{`↓ ${formatRate(torrent.downloadRate)} · ↑ ${formatRate(torrent.uploadRate)}`}</p>
        <p className="text-xs tabular-nums text-muted">
          {`${tr('Up', '上传')} ${formatBytes(torrent.uploadedBytes)}`}
          {torrent.ratio !== null && ` · ${tr('ratio', '分享率')} ${torrent.ratio.toFixed(2)}`}
        </p>
        {limits.length > 0 && <p className="text-xs tabular-nums text-warning">{`${tr('Limit', '限速')} ${limits.join(' ')}`}</p>}
      </Table.Cell>
      <Table.Cell>
        {torrent.owners.length === 0
          ? <span className="text-sm text-muted">—</span>
          : (
            <ul className="space-y-1">
              {torrent.owners.map((owner) => (
                <li className="flex items-center gap-1 text-sm" key={owner.userId}>
                  <span className="min-w-0 truncate">{owner.username}</span>
                  <RemoveOwnerButton onRemoved={onChanged} owner={owner} torrent={torrent} />
                </li>
              ))}
            </ul>
          )}
      </Table.Cell>
      <Table.Cell>
        <StatusChip tone={status.tone}>{status.label}</StatusChip>
        {torrent.problem !== null && <p className="mt-1 text-xs text-danger">{problemLabel(torrent.problem, tr)}</p>}
        {torrent.overQuota && !torrent.paused && <p className="mt-1 text-xs text-warning">{tr('Over quota', '超出配额')}</p>}
      </Table.Cell>
      <Table.Cell>
        <div className="flex justify-end gap-1">
          {downloading && (
            <IconButton
              icon={torrent.paused ? Play : Pause}
              isPending={pending}
              label={`${torrent.paused ? tr('Resume', '继续') : tr('Pause', '暂停')} ${torrent.name}`}
              onPress={() => { void togglePause(); }}
            />
          )}
          <IconButton icon={Gauge} label={`${tr('Speed limits', '限速')} ${torrent.name}`} onPress={onEditLimits} />
          <IconButton icon={FolderOpen} label={`${tr('Files', '文件')} ${torrent.name}`} onPress={onShowFiles} />
          <RemoveTorrentButton onRemoved={onChanged} torrent={torrent} />
        </div>
      </Table.Cell>
    </Table.Row>
  );
}

function IconButton({ icon: Icon, label, onPress, isPending }: {
  icon: typeof Pause;
  label: string;
  onPress: () => void;
  isPending?: boolean;
}) {
  return (
    <Tooltip>
      <Button aria-label={label} isIconOnly isPending={isPending ?? false} onPress={onPress} size="sm" variant="ghost">
        <Icon aria-hidden="true" className="size-4" />
      </Button>
      <Tooltip.Content>{label}</Tooltip.Content>
    </Tooltip>
  );
}

function RemoveTorrentButton({ torrent, onRemoved }: { torrent: BtSpaceTorrent; onRemoved: () => void }) {
  const tr = useTranslate();
  const [pending, setPending] = useState(false);
  return (
    <ConfirmDialog
      cancelLabel={tr('Cancel', '取消')}
      closeLabel={tr('Close', '关闭')}
      confirmLabel={tr('Remove for everyone', '为所有人移除')}
      description={tr('This removes the torrent from every owner and deletes its downloaded files.', '这会将该种子从所有持有者处移除，并删除已下载的文件。')}
      errorDescription={tr('The torrent could not be removed.', '无法移除该种子。')}
      errorTitle={tr('Remove failed', '移除失败')}
      isPending={pending}
      onConfirm={async () => {
        setPending(true);
        try {
          await removeBtSpaceTorrent(torrent.id);
          onRemoved();
        } finally {
          setPending(false);
        }
      }}
      title={tr('Remove this torrent for everyone?', '为所有人移除这个种子？')}
      trigger={(
        <Button aria-label={`${tr('Remove', '移除')} ${torrent.name}`} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}

function RemoveOwnerButton({ torrent, owner, onRemoved }: { torrent: BtSpaceTorrent; owner: BtSpaceOwner; onRemoved: () => void }) {
  const tr = useTranslate();
  const [pending, setPending] = useState(false);
  return (
    <ConfirmDialog
      cancelLabel={tr('Cancel', '取消')}
      closeLabel={tr('Close', '关闭')}
      confirmLabel={tr('Remove', '移除')}
      description={tr('The torrent leaves this user\'s BT space. When no owner is left, it is removed from the downloader and its files are deleted.', '该种子会从此用户的 BT 空间移除。没有持有者后，会从下载器中删除并删除文件。')}
      errorDescription={tr('The owner could not be removed.', '无法移除该持有者。')}
      errorTitle={tr('Remove failed', '移除失败')}
      isPending={pending}
      onConfirm={async () => {
        setPending(true);
        try {
          await removeBtSpaceOwner(torrent.id, owner.userId);
          onRemoved();
        } finally {
          setPending(false);
        }
      }}
      title={`${tr('Remove from', '从此用户移除')} ${owner.username}?`}
      trigger={(
        <Button aria-label={`${tr('Remove owner', '移除持有者')} ${owner.username}`} className="size-6 min-w-6" isIconOnly size="sm" variant="ghost">
          <UserMinus aria-hidden="true" className="size-3.5" />
        </Button>
      )}
    />
  );
}

function LimitsDialog({ torrent, onClose, onSaved }: { torrent: BtSpaceTorrent; onClose: () => void; onSaved: () => void }) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [download, setDownload] = useState(toUnitText(torrent.downloadLimit, KIB));
  const [upload, setUpload] = useState(toUnitText(torrent.uploadLimit, KIB));
  const [pending, setPending] = useState(false);
  const downloadBytes = parseUnitText(download, KIB, { allowZero: false });
  const uploadBytes = parseUnitText(upload, KIB, { allowZero: false });
  const invalid = downloadBytes === undefined || uploadBytes === undefined;
  const save = async () => {
    if (invalid) return;
    setPending(true);
    try {
      await setBtSpaceLimits(torrent.id, downloadBytes, uploadBytes);
      notify(tr('Speed limits saved.', '限速已保存。'), { type: 'success' });
      onSaved();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      notify(controlFailure(failure, tr), { type: 'error' });
    } finally {
      setPending(false);
    }
  };
  return (
    <Modal isOpen onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
      <Modal.Backdrop isDismissable={!pending}>
        <Modal.Container placement="center" size="sm">
          <Modal.Dialog>
            <Modal.CloseTrigger aria-label={tr('Close', '关闭')} isDisabled={pending} />
            <Modal.Header>
              <Modal.Heading>{tr('Speed limits', '限速')}</Modal.Heading>
            </Modal.Header>
            <Modal.Body>
              <p className="mb-4 break-words text-sm text-muted">{torrent.name}</p>
              <fieldset className="grid gap-4 sm:grid-cols-2" disabled={pending}>
                <LimitField label={tr('Download (KiB/s)', '下载（KiB/s）')} onChange={setDownload} value={download} />
                <LimitField label={tr('Upload (KiB/s)', '上传（KiB/s）')} onChange={setUpload} value={upload} />
              </fieldset>
              <p className="mt-3 text-xs text-muted">{tr('Leave blank for no limit.', '留空表示不限速。')}</p>
              {invalid && (
                <Alert className="mt-3" status="danger"><Alert.Content><Alert.Description>{tr('Enter a positive number or leave the field blank.', '请输入正数，或留空。')}</Alert.Description></Alert.Content></Alert>
              )}
            </Modal.Body>
            <Modal.Footer>
              <Button isDisabled={pending} onPress={onClose} variant="secondary">{tr('Cancel', '取消')}</Button>
              <Button isDisabled={invalid} isPending={pending} onPress={() => { void save(); }}>{tr('Save', '保存')}</Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </Modal>
  );
}

function LimitField({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  return (
    <TextField fullWidth>
      <Label>{label}</Label>
      <Input inputMode="decimal" onChange={(event) => { onChange(event.currentTarget.value); }} value={value} />
    </TextField>
  );
}

function controlFailure(failure: unknown, tr: (english: string, chinese?: string) => string): string {
  if (failure instanceof ApiError) {
    if (failure.status === 422) return tr('This downloader does not support that.', '该下载器不支持此操作。');
    if (failure.status === 502) return tr('The downloader could not be reached.', '无法连接下载器。');
    if (failure.status === 409) return tr('The torrent changed. Reload and try again.', '种子状态已变化，请刷新后重试。');
  }
  return tr('The change could not be applied.', '操作失败。');
}
