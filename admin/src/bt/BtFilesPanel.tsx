import { Alert, Button, ListBox, ProgressBar, Select, Table } from '@heroui/react';
import { Trash2 } from 'lucide-react';
import { useCallback, useState } from 'react';

import { useTranslate } from '../settings/i18n';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { StatusChip } from '../ui/StatusChip';
import { PageError } from '../ui/SystemPages';
import {
  deleteBtOrphan,
  getBtSpaceFiles,
  listBtOrphans,
  listBtSpaceTorrents,
  type BtOrphan,
} from './btAdminApi';
import { formatBytes, formatPercent } from './btFormat';
import { torrentStatus } from './btLabels';
import { useBtLoad } from './useBtLoad';

const POLL_MS = 5_000;

export function BtFilesPanel({ initialTorrentId, onSelect }: { initialTorrentId: string | null; onSelect: (id: string) => void }) {
  const tr = useTranslate();
  const [torrentId, setTorrentId] = useState(initialTorrentId ?? '');
  const torrents = useBtLoad(useCallback((signal: AbortSignal) => listBtSpaceTorrents({}, signal), []));
  const select = (id: string) => { setTorrentId(id); onSelect(id); };

  return (
    <div className="space-y-8">
      <section className="space-y-4">
        <h2 className="text-lg font-semibold">{tr('Torrent files', '种子文件')}</h2>
        <Select
          aria-label={tr('Torrent', '种子')}
          className="w-full max-w-xl"
          isDisabled={torrents.value === null || torrents.value.length === 0}
          onChange={(key) => { if (typeof key === 'string') select(key); }}
          placeholder={tr('Choose a torrent', '选择种子')}
          value={torrentId === '' ? null : torrentId}
        >
          <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
          <Select.Popover>
            <ListBox>
              {(torrents.value ?? []).map((torrent) => (
                <ListBox.Item id={torrent.id} key={torrent.id} textValue={torrent.name}>{torrent.name}<ListBox.ItemIndicator /></ListBox.Item>
              ))}
            </ListBox>
          </Select.Popover>
        </Select>
        {torrents.error !== null && <PageError error={torrents.error} headingLevel={2} onRetry={() => { void torrents.reload(); }} />}
        {torrentId !== '' && <TorrentFiles key={torrentId} torrentId={torrentId} />}
      </section>
      <OrphanSection />
    </div>
  );
}

function TorrentFiles({ torrentId }: { torrentId: string }) {
  const tr = useTranslate();
  const fetcher = useCallback((signal: AbortSignal) => getBtSpaceFiles(torrentId, signal), [torrentId]);
  const { value, error, reload } = useBtLoad(fetcher, POLL_MS);
  if (value === null) {
    return error === null ? null : <PageError error={error} headingLevel={2} onRetry={() => { void reload(); }} />;
  }
  const status = torrentStatus(value.torrent, tr);
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-3 text-sm">
        <StatusChip tone={status.tone}>{status.label}</StatusChip>
        <span className="tabular-nums text-muted">{`${formatPercent(value.torrent.progress)} · ${formatBytes(value.torrent.totalSize)}`}</span>
        <span className="break-all font-mono text-xs text-muted">{value.torrent.infoHash}</span>
      </div>
      {value.files.length === 0 ? (
        <div className="rounded-lg border border-dashed border-border p-6 text-center text-sm text-muted">
          {tr('The file list is not known yet.', '暂时还不知道文件列表。')}
        </div>
      ) : (
        <Table variant="secondary">
          <Table.ScrollContainer className="overflow-auto">
            <Table.Content aria-label={tr('Torrent files', '种子文件')} className="min-w-[48rem] table-fixed">
              <Table.Header>
                <Table.Column isRowHeader>{tr('Path', '路径')}</Table.Column>
                <Table.Column className="w-28">{tr('Type', '类型')}</Table.Column>
                <Table.Column className="w-28 text-right">{tr('Size', '大小')}</Table.Column>
                <Table.Column className="w-56">{tr('Downloaded', '已下载')}</Table.Column>
              </Table.Header>
              <Table.Body>
                {value.files.map((file) => {
                  const fraction = file.size === 0 ? 1 : file.completed / file.size;
                  return (
                    <Table.Row id={file.id} key={file.id}>
                      <Table.Cell><span className="break-all text-sm">{file.path}</span></Table.Cell>
                      <Table.Cell><span className="text-sm text-muted">{file.mediaKind}</span></Table.Cell>
                      <Table.Cell><span className="block text-right text-sm tabular-nums">{formatBytes(file.size)}</span></Table.Cell>
                      <Table.Cell>
                        <ProgressBar aria-label={`${file.path} ${tr('progress', '进度')}`} color={fraction >= 1 ? 'success' : 'accent'} size="sm" value={fraction * 100}>
                          <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
                        </ProgressBar>
                        <p className="mt-1 text-xs tabular-nums text-muted">
                          {formatPercent(fraction)}
                          {fraction < 1 && file.available > 0 && ` · ${tr('playable to', '可播放至')} ${formatBytes(file.available)}`}
                        </p>
                      </Table.Cell>
                    </Table.Row>
                  );
                })}
              </Table.Body>
            </Table.Content>
          </Table.ScrollContainer>
        </Table>
      )}
    </div>
  );
}

function OrphanSection() {
  const tr = useTranslate();
  const { value, error, reload } = useBtLoad(listBtOrphans);
  const refresh = () => { void reload(); };
  return (
    <section className="space-y-4">
      <div>
        <h2 className="text-lg font-semibold">{tr('Orphan folders', '孤立文件夹')}</h2>
        <p className="text-sm text-muted">{tr('Torrent folders in the BT folder that no torrent record refers to, for example left over after a downloader failed to delete them.', 'BT 文件夹中没有任何种子记录引用的哈希文件夹，例如下载器删除失败后遗留的文件。')}</p>
      </div>
      {value === null ? (
        error !== null && <PageError error={error} headingLevel={2} onRetry={refresh} />
      ) : (
        <>
          {value.rootPath === null && (
            <Alert status="warning"><Alert.Content><Alert.Description>{tr('The BT space is not configured.', '尚未配置 BT 空间。')}</Alert.Description></Alert.Content></Alert>
          )}
          {value.rootPath !== null && !value.writable && value.items.length > 0 && (
            <Alert status="warning"><Alert.Content><Alert.Description>{tr('TJXY cannot write to the BT folder, so it cannot delete these folders. Grant write access or delete them on the server.', 'TJXY 对 BT 文件夹没有写权限，无法删除这些文件夹。请授予写权限，或在服务器上手动删除。')}</Alert.Description></Alert.Content></Alert>
          )}
          {value.items.length === 0 ? (
            value.rootPath !== null && (
              <div className="rounded-lg border border-dashed border-border p-6 text-center text-sm text-muted">
                {tr('No orphan folders.', '没有孤立文件夹。')}
              </div>
            )
          ) : (
            <ul className="divide-y divide-border rounded-lg border border-border">
              {value.items.map((orphan) => (
                <li className="flex flex-wrap items-center justify-between gap-3 p-4" key={orphan.infoHash}>
                  <div className="min-w-0">
                    <p className="break-all font-mono text-sm">{orphan.infoHash}</p>
                    <p className="text-xs tabular-nums text-muted">
                      {`${orphan.sizeTruncated ? '≥ ' : ''}${formatBytes(orphan.size)}`}
                      {orphan.modifiedAt !== null && ` · ${new Date(orphan.modifiedAt).toLocaleString()}`}
                    </p>
                  </div>
                  <DeleteOrphanButton isDisabled={!value.writable} onDeleted={refresh} orphan={orphan} />
                </li>
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
}

function DeleteOrphanButton({ orphan, isDisabled, onDeleted }: { orphan: BtOrphan; isDisabled: boolean; onDeleted: () => void }) {
  const tr = useTranslate();
  const [pending, setPending] = useState(false);
  return (
    <ConfirmDialog
      cancelLabel={tr('Cancel', '取消')}
      closeLabel={tr('Close', '关闭')}
      confirmLabel={tr('Delete folder', '删除文件夹')}
      description={tr('The folder and everything in it are deleted from the server. This cannot be undone.', '该文件夹及其中的所有内容会从服务器上删除，无法恢复。')}
      errorDescription={tr('The folder could not be deleted. It may be in use by a torrent again.', '无法删除该文件夹，它可能又被某个种子使用了。')}
      errorTitle={tr('Delete failed', '删除失败')}
      isPending={pending}
      onConfirm={async () => {
        setPending(true);
        try {
          await deleteBtOrphan(orphan.infoHash);
          onDeleted();
        } finally {
          setPending(false);
        }
      }}
      title={tr('Delete this orphan folder?', '删除这个孤立文件夹？')}
      trigger={(
        <Button aria-label={`${tr('Delete', '删除')} ${orphan.infoHash}`} isDisabled={isDisabled} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}
