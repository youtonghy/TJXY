import { Alert, Button, Card, Input, Label, ListBox, Modal, Skeleton, TextField } from '@heroui/react';
import { ChevronRight, Download, File, Folder, FolderInput, FolderPlus, Music, Pencil, Play, Trash2, Video } from 'lucide-react';
import { useEffect, useState, type SyntheticEvent } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';

import { formatBytes, formatPercent } from '../../bt/btFormat';
import { useTranslate } from '../../settings/i18n';
import { ConfirmDialog } from '../../ui/ConfirmDialog';
import {
  createBtFolder,
  deleteBtNodes,
  issueBtDownload,
  listBtDrive,
  listBtFolders,
  updateBtNode,
  type BtDriveListing,
  type BtDriveNode,
  type BtFolder,
} from './btApi';
import { useBtDrive } from './btDriveContext';
import { folderChoices } from './btDriveTree';
import { btErrorMessage } from './btMessages';

/** How often a folder with downloading files is refreshed. */
const DOWNLOADING_REFRESH_MS = 5_000;

type Dialog =
  | { kind: 'folder' }
  | { kind: 'rename'; node: BtDriveNode }
  | { kind: 'move'; node: BtDriveNode };

export function BtFilesPage() {
  const tr = useTranslate();
  const { folderId = null } = useParams();
  const navigate = useNavigate();
  const { reloadQuota } = useBtDrive();
  const [listing, setListing] = useState<BtDriveListing>();
  const [error, setError] = useState<unknown>();
  const [actionError, setActionError] = useState<string>();
  const [refreshKey, setRefreshKey] = useState(0);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const reload = () => { setRefreshKey((key) => key + 1); };

  useEffect(() => {
    let active = true;
    void listBtDrive(folderId)
      .then((next) => { if (active) { setListing(next); setError(undefined); } })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, [folderId, refreshKey]);

  const downloading = listing?.items.some((item) => item.file?.torrentState === 'Downloading') === true;
  useEffect(() => {
    if (!downloading) return undefined;
    const timer = window.setInterval(() => { setRefreshKey((key) => key + 1); }, DOWNLOADING_REFRESH_MS);
    return () => { window.clearInterval(timer); };
  }, [downloading]);

  const download = async (node: BtDriveNode) => {
    if (node.file === null) return;
    setActionError(undefined);
    try {
      const url = await issueBtDownload(node.file.fileId);
      const link = document.createElement('a');
      link.href = url;
      link.rel = 'noopener';
      link.download = node.name;
      document.body.append(link);
      link.click();
      link.remove();
    } catch (reason) {
      setActionError(btErrorMessage(reason, tr));
    }
  };

  const folderLink = (id: string | null) => (id === null ? '/app/bt/files' : `/app/bt/files/${id}`);
  const crumbs = listing === undefined ? [] : [...listing.path, ...(listing.folder === null ? [] : [listing.folder])];

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <nav aria-label={tr('Folder path', '文件夹路径')} className="min-w-0 text-sm">
          <ol className="flex min-w-0 flex-wrap items-center gap-1">
            <li>
              {crumbs.length === 0
                ? <span aria-current="page" className="font-medium">{tr('My files', '我的文件')}</span>
                : <Link className="text-accent hover:underline" to={folderLink(null)}>{tr('My files', '我的文件')}</Link>}
            </li>
            {crumbs.map((crumb, index) => (
              <li className="flex min-w-0 items-center gap-1" key={crumb.id}>
                <ChevronRight aria-hidden="true" className="size-3.5 shrink-0 text-muted" />
                {index === crumbs.length - 1
                  ? <span aria-current="page" className="truncate font-medium">{crumb.name}</span>
                  : <Link className="truncate text-accent hover:underline" to={folderLink(crumb.id)}>{crumb.name}</Link>}
              </li>
            ))}
          </ol>
        </nav>
        <Button onPress={() => { setDialog({ kind: 'folder' }); }} size="sm" variant="secondary">
          <FolderPlus aria-hidden="true" className="size-4" />{tr('New folder', '新建文件夹')}
        </Button>
      </div>
      {error !== undefined && (
        <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{btErrorMessage(error, tr)}</Alert.Description></Alert.Content></Alert>
      )}
      {actionError !== undefined && (
        <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{actionError}</Alert.Description></Alert.Content></Alert>
      )}
      {listing === undefined ? (
        error === undefined && <div className="space-y-2">{[0, 1, 2].map((key) => <Skeleton className="h-14 w-full rounded-xl" key={key} />)}</div>
      ) : listing.items.length === 0 ? (
        <Card>
          <Card.Content className="py-10 text-center text-muted">
            {folderId === null
              ? tr('Your drive is empty. Files of the torrents you download appear here.', '网盘是空的。下载完成的种子文件会出现在这里。')
              : tr('This folder is empty.', '这个文件夹是空的。')}
          </Card.Content>
        </Card>
      ) : (
        <Card className="p-0">
          <ul aria-label={tr('Files and folders', '文件和文件夹')} className="divide-y divide-separator">
            {listing.items.map((node) => (
              <li className="flex items-center gap-3 px-4 py-3" key={node.id}>
                <NodeIcon node={node} />
                <div className="min-w-0 flex-1">
                  {node.kind === 'Folder' ? (
                    <Link className="break-all text-sm font-medium hover:underline" to={folderLink(node.id)}>{node.name}</Link>
                  ) : (
                    <p className="break-all text-sm">{node.name}</p>
                  )}
                  <p className="text-xs tabular-nums text-muted">{nodeDetail(node, tr)}</p>
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  {node.file !== null && node.file.mediaKind !== 'Other' && (
                    <Button
                      aria-label={`${tr('Play', '播放')} ${node.name}`}
                      isDisabled={!node.file.playable}
                      isIconOnly
                      onPress={() => { if (node.file !== null) void navigate(`/app/bt/play/${node.file.torrentId}?file=${node.file.fileId}`); }}
                      size="sm"
                      variant="ghost"
                    >
                      <Play aria-hidden="true" className="size-4" />
                    </Button>
                  )}
                  {node.file !== null && (
                    <Button aria-label={`${tr('Download', '下载')} ${node.name}`} isDisabled={!node.file.downloadable} isIconOnly onPress={() => { void download(node); }} size="sm" variant="ghost">
                      <Download aria-hidden="true" className="size-4" />
                    </Button>
                  )}
                  <Button aria-label={`${tr('Rename', '重命名')} ${node.name}`} isIconOnly onPress={() => { setDialog({ kind: 'rename', node }); }} size="sm" variant="ghost">
                    <Pencil aria-hidden="true" className="size-4" />
                  </Button>
                  <Button aria-label={`${tr('Move', '移动')} ${node.name}`} isIconOnly onPress={() => { setDialog({ kind: 'move', node }); }} size="sm" variant="ghost">
                    <FolderInput aria-hidden="true" className="size-4" />
                  </Button>
                  <DeleteButton node={node} onDeleted={() => { reload(); reloadQuota(); }} />
                </div>
              </li>
            ))}
          </ul>
        </Card>
      )}
      {dialog?.kind === 'folder' && (
        <NameDialog
          initial=""
          onClose={() => { setDialog(null); }}
          onSubmit={async (name) => { await createBtFolder(folderId, name); reload(); }}
          submitLabel={tr('Create', '创建')}
          title={tr('New folder', '新建文件夹')}
        />
      )}
      {dialog?.kind === 'rename' && (
        <NameDialog
          initial={dialog.node.name}
          onClose={() => { setDialog(null); }}
          onSubmit={async (name) => { await updateBtNode(dialog.node.id, { name }); reload(); }}
          submitLabel={tr('Rename', '重命名')}
          title={tr('Rename', '重命名')}
        />
      )}
      {dialog?.kind === 'move' && (
        <MoveDialog
          node={dialog.node}
          onClose={() => { setDialog(null); }}
          onMoved={reload}
        />
      )}
    </div>
  );
}

function nodeDetail(node: BtDriveNode, tr: (english: string, chinese?: string) => string): string {
  if (node.kind === 'Folder') {
    return `${String(node.childCount)} ${tr('items', '项')} · ${formatBytes(node.size)}`;
  }
  const file = node.file;
  if (file === null) return formatBytes(node.size);
  const parts = [formatBytes(node.size)];
  if (file.torrentState === 'Downloading' && file.completed < node.size) {
    parts.push(`${tr('downloading', '下载中')} ${formatPercent(node.size === 0 ? 1 : file.completed / node.size)}`);
  } else if (file.torrentState !== 'Completed' && file.torrentState !== 'Downloading') {
    parts.push(tr('unavailable', '不可用'));
  }
  if (file.position?.played === true) parts.push(tr('watched', '已看完'));
  return parts.join(' · ');
}

function NodeIcon({ node }: { node: BtDriveNode }) {
  const className = 'size-5 shrink-0 text-muted';
  if (node.kind === 'Folder') return <Folder aria-hidden="true" className="size-5 shrink-0 text-accent" />;
  if (node.file?.mediaKind === 'Video') return <Video aria-hidden="true" className={className} />;
  if (node.file?.mediaKind === 'Audio') return <Music aria-hidden="true" className={className} />;
  return <File aria-hidden="true" className={className} />;
}

function DeleteButton({ node, onDeleted }: { node: BtDriveNode; onDeleted: () => void }) {
  const tr = useTranslate();
  const [pending, setPending] = useState(false);
  return (
    <ConfirmDialog
      cancelLabel={tr('Cancel', '取消')}
      closeLabel={tr('Close', '关闭')}
      confirmLabel={tr('Delete', '删除')}
      description={node.kind === 'Folder'
        ? tr('The folder and everything in it leave your drive. Files nobody else keeps are cleaned up after a while.', '文件夹及其中的所有内容会从你的网盘中删除。没有其他人保留的文件会在一段时间后被清理。')
        : tr('The file leaves your drive and no longer counts toward your space. If nobody else keeps it, it is cleaned up after a while.', '文件会从你的网盘中删除，不再占用你的空间。如果没有其他人保留，它会在一段时间后被清理。')}
      errorDescription={tr('It could not be deleted. Try again.', '删除失败，请重试。')}
      errorTitle={tr('Delete failed', '删除失败')}
      isPending={pending}
      onConfirm={async () => {
        setPending(true);
        try {
          await deleteBtNodes([node.id]);
          onDeleted();
        } finally {
          setPending(false);
        }
      }}
      title={tr(`Delete “${node.name}”?`, `删除“${node.name}”？`)}
      trigger={(
        <Button aria-label={`${tr('Delete', '删除')} ${node.name}`} isIconOnly size="sm" variant="ghost">
          <Trash2 aria-hidden="true" className="size-4" />
        </Button>
      )}
    />
  );
}

function NameDialog({ title, initial, submitLabel, onSubmit, onClose }: {
  title: string;
  initial: string;
  submitLabel: string;
  onSubmit: (name: string) => Promise<void>;
  onClose: () => void;
}) {
  const tr = useTranslate();
  const [name, setName] = useState(initial);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();
  const submit = async (event: SyntheticEvent<HTMLFormElement, SubmitEvent>) => {
    event.preventDefault();
    setPending(true);
    setError(undefined);
    try {
      await onSubmit(name);
      onClose();
    } catch (reason) {
      setError(btErrorMessage(reason, tr));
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
            <Modal.Header><Modal.Heading>{title}</Modal.Heading></Modal.Header>
            <Modal.Body>
              <form id="bt-name-form" onSubmit={(event) => { void submit(event); }}>
                <TextField fullWidth isRequired>
                  <Label>{tr('Name', '名称')}</Label>
                  <Input autoFocus maxLength={255} onChange={(event) => { setName(event.target.value); }} value={name} />
                </TextField>
              </form>
              {error !== undefined && <p className="mt-3 text-sm text-danger" role="alert">{error}</p>}
            </Modal.Body>
            <Modal.Footer>
              <Button isDisabled={pending} onPress={onClose} variant="tertiary">{tr('Cancel', '取消')}</Button>
              <Button form="bt-name-form" isDisabled={name.trim().length === 0} isPending={pending} type="submit">{submitLabel}</Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </Modal>
  );
}

const TOP_LEVEL = 'top';

function MoveDialog({ node, onClose, onMoved }: { node: BtDriveNode; onClose: () => void; onMoved: () => void }) {
  const tr = useTranslate();
  const [folders, setFolders] = useState<BtFolder[]>();
  const [target, setTarget] = useState<string>(node.parentId ?? TOP_LEVEL);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();

  useEffect(() => {
    let active = true;
    void listBtFolders()
      .then((items) => { if (active) setFolders(items); })
      .catch((reason: unknown) => { if (active) setError(btErrorMessage(reason, tr)); });
    return () => { active = false; };
  }, [tr]);

  const choices = folders === undefined ? [] : folderChoices(folders, node);
  const move = async () => {
    setPending(true);
    setError(undefined);
    try {
      await updateBtNode(node.id, { parentId: target === TOP_LEVEL ? null : target });
      onMoved();
      onClose();
    } catch (reason) {
      setError(btErrorMessage(reason, tr));
    } finally {
      setPending(false);
    }
  };
  return (
    <Modal isOpen onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
      <Modal.Backdrop isDismissable={!pending}>
        <Modal.Container placement="center" size="md">
          <Modal.Dialog>
            <Modal.CloseTrigger aria-label={tr('Close', '关闭')} isDisabled={pending} />
            <Modal.Header><Modal.Heading>{tr(`Move “${node.name}”`, `移动“${node.name}”`)}</Modal.Heading></Modal.Header>
            <Modal.Body>
              <ListBox
                aria-label={tr('Destination folder', '目标文件夹')}
                className="max-h-72 overflow-y-auto"
                onSelectionChange={(keys) => { if (keys !== 'all') { const [key] = [...keys]; if (key !== undefined) setTarget(String(key)); } }}
                selectedKeys={[target]}
                selectionMode="single"
              >
                <ListBox.Item id={TOP_LEVEL} textValue={tr('My files', '我的文件')}>
                  <Folder aria-hidden="true" className="size-4 text-accent" />{tr('My files', '我的文件')}<ListBox.ItemIndicator />
                </ListBox.Item>
                {choices.map(({ folder, depth }) => (
                  <ListBox.Item id={folder.id} key={folder.id} textValue={folder.name}>
                    <span style={{ paddingInlineStart: `${String(depth * 1.25)}rem` }} className="inline-flex items-center gap-2">
                      <Folder aria-hidden="true" className="size-4 text-accent" />{folder.name}
                    </span>
                    <ListBox.ItemIndicator />
                  </ListBox.Item>
                ))}
              </ListBox>
              {error !== undefined && <p className="mt-3 text-sm text-danger" role="alert">{error}</p>}
            </Modal.Body>
            <Modal.Footer>
              <Button isDisabled={pending} onPress={onClose} variant="tertiary">{tr('Cancel', '取消')}</Button>
              <Button isDisabled={target === (node.parentId ?? TOP_LEVEL)} isPending={pending} onPress={() => { void move(); }}>{tr('Move here', '移到这里')}</Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </Modal>
  );
}
