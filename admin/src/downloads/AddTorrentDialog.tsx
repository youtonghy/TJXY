import { Alert, Button, Description, Input, Label, ListBox, Modal, Radio, RadioGroup, Select, TextArea, TextField } from '@heroui/react';
import { Plus } from 'lucide-react';
import { useLogoutIfAccessDenied, useNotify } from 'ra-core';
import { useEffect, useRef, useState } from 'react';

import { ApiError } from '../api/httpClient';
import type { LibraryOption } from '../libraries/libraryApi';
import { listLibraryFolders, type LibraryFolder } from '../libraries/libraryFoldersApi';
import { useTranslate } from '../settings/i18n';
import { MAX_TORRENT_FILE_BYTES, addDownloadTask, type DownloadClient } from './downloadApi';

type SourceKind = 'magnet' | 'file';

export function AddTorrentDialog({
  clients,
  isOpen,
  libraries,
  onAdded,
  onClose,
}: {
  clients: DownloadClient[];
  isOpen: boolean;
  libraries: LibraryOption[];
  onAdded: () => void;
  onClose: () => void;
}) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const enabledClients = clients.filter((client) => client.enabled);
  const [clientId, setClientId] = useState(enabledClients[0]?.id ?? '');
  const [libraryId, setLibraryId] = useState(libraries[0]?.id ?? '');
  const [folders, setFolders] = useState<LibraryFolder[] | null>(null);
  const [folderId, setFolderId] = useState('');
  const [relativePath, setRelativePath] = useState('');
  const [sourceKind, setSourceKind] = useState<SourceKind>('magnet');
  const [magnetUri, setMagnetUri] = useState('');
  const [torrentFile, setTorrentFile] = useState<File | null>(null);
  const [pending, setPending] = useState(false);
  const pendingRef = useRef(false);

  useEffect(() => {
    if (libraryId === '') return undefined;
    const abort = new AbortController();
    listLibraryFolders(libraryId, abort.signal)
      .then((items) => {
        if (abort.signal.aborted) return;
        const local = items.filter((folder) => folder.provider === 'filesystem');
        setFolders(local);
        setFolderId(local[0]?.id ?? '');
      })
      .catch(async (failure: unknown) => {
        if (abort.signal.aborted || await logoutIfAccessDenied(failure)) return;
        setFolders([]);
      });
    return () => { abort.abort(); };
  }, [libraryId, logoutIfAccessDenied]);

  const selectedFolder = folders?.find((folder) => folder.id === folderId) ?? null;
  const hasSource = sourceKind === 'magnet' ? magnetUri.trim().length > 0 : torrentFile !== null;
  const canSubmit = !pending && clientId !== '' && libraryId !== '' && selectedFolder !== null && hasSource;

  const submit = async () => {
    if (pendingRef.current || !canSubmit) return;
    pendingRef.current = true;
    setPending(true);
    try {
      const result = await addDownloadTask({
        clientId,
        libraryId,
        storageRootId: folderId,
        relativePath,
        source: sourceKind === 'magnet' || torrentFile === null ? { magnetUri } : { torrentFile },
      });
      notify(result.duplicate
        ? tr('This torrent is already being tracked.', '这个种子已在跟踪中。')
        : tr('Torrent sent to the downloader.', '种子已发送到下载器。'), { type: result.duplicate ? 'info' : 'success' });
      onAdded();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      notify(addFailureMessage(failure, tr), { type: 'error' });
    } finally {
      pendingRef.current = false;
      setPending(false);
    }
  };

  return (
    <Modal isOpen={isOpen} onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
      <Modal.Backdrop isDismissable={!pending} isKeyboardDismissDisabled={pending}>
        <Modal.Container placement="center" size="lg">
          <Modal.Dialog>
            <Modal.CloseTrigger aria-label={tr('Close', '关闭')} isDisabled={pending} />
            <Modal.Header>
              <Modal.Heading>{tr('Add torrent', '添加种子')}</Modal.Heading>
            </Modal.Header>
            <Modal.Body>
              <fieldset className="space-y-5" disabled={pending}>
                <ChoiceSelect
                  isDisabled={pending}
                  label={tr('Downloader', '下载器')}
                  onChange={setClientId}
                  options={enabledClients.map((client) => ({ id: client.id, label: client.name }))}
                  value={clientId}
                />
                <div className="grid gap-4 sm:grid-cols-2">
                  <ChoiceSelect
                    isDisabled={pending}
                    label={tr('Library', '媒体库')}
                    onChange={(id) => {
                      if (id === libraryId) return;
                      setFolders(null);
                      setFolderId('');
                      setLibraryId(id);
                    }}
                    options={libraries.map((library) => ({ id: library.id, label: library.name }))}
                    value={libraryId}
                  />
                  <ChoiceSelect
                    isDisabled={pending || folders === null || folders.length === 0}
                    label={tr('Library folder', '媒体库文件夹')}
                    onChange={setFolderId}
                    options={(folders ?? []).map((folder) => ({ id: folder.id, label: folder.path ?? folder.name }))}
                    value={folderId}
                  />
                </div>
                {folders !== null && folders.length === 0 && (
                  <Alert status="warning">
                    <Alert.Content>
                      <Alert.Title>{tr('No local folder in this library', '该媒体库没有本地文件夹')}</Alert.Title>
                      <Alert.Description>{tr('Downloads can only be saved into local filesystem folders, not cloud drives.', '下载只能保存到本地文件系统文件夹，不能保存到云盘。')}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                <TextField fullWidth>
                  <Label>{tr('Sub-folder (optional)', '子目录（可选）')}</Label>
                  <Input maxLength={1024} onChange={(event) => { setRelativePath(event.currentTarget.value); }} placeholder={tr('For example: New Releases', '例如：新片')} value={relativePath} />
                  <Description>{selectedFolder?.path
                    ? `${tr('Saves into', '保存到')} ${joinPath(selectedFolder.path, relativePath)}`
                    : tr('Relative to the selected library folder.', '相对于所选媒体库文件夹。')}</Description>
                </TextField>
                <RadioGroup onChange={(value) => { setSourceKind(value as SourceKind); }} orientation="horizontal" value={sourceKind}>
                  <Label>{tr('Source', '来源')}</Label>
                  <Radio value="magnet"><Radio.Control><Radio.Indicator /></Radio.Control><Radio.Content>{tr('Magnet link', '磁力链接')}</Radio.Content></Radio>
                  <Radio value="file"><Radio.Control><Radio.Indicator /></Radio.Control><Radio.Content>{tr('Torrent file', '种子文件')}</Radio.Content></Radio>
                </RadioGroup>
                {sourceKind === 'magnet' ? (
                  <TextField fullWidth>
                    <Label>{tr('Magnet link', '磁力链接')}</Label>
                    <TextArea className="min-h-24 font-mono text-xs" onChange={(event) => { setMagnetUri(event.currentTarget.value); }} placeholder="magnet:?xt=urn:btih:..." value={magnetUri} />
                  </TextField>
                ) : (
                  <label className="block space-y-2 text-sm">
                    <span className="font-medium">{tr('Torrent file', '种子文件')}</span>
                    <input
                      accept=".torrent,application/x-bittorrent"
                      aria-label={tr('Torrent file', '种子文件')}
                      className="block w-full text-sm"
                      onChange={(event) => {
                        const file = event.currentTarget.files?.[0] ?? null;
                        if (file !== null && file.size > MAX_TORRENT_FILE_BYTES) {
                          notify(tr('The torrent file is larger than 2 MiB.', '种子文件超过 2 MiB。'), { type: 'error' });
                          event.currentTarget.value = '';
                          setTorrentFile(null);
                          return;
                        }
                        setTorrentFile(file);
                      }}
                      type="file"
                    />
                  </label>
                )}
              </fieldset>
            </Modal.Body>
            <Modal.Footer>
              <Button isDisabled={pending} onPress={onClose} variant="secondary">{tr('Cancel', '取消')}</Button>
              <Button isDisabled={!canSubmit} isPending={pending} onPress={() => { void submit(); }}>
                <Plus className="size-4" />{tr('Start download', '开始下载')}
              </Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </Modal>
  );
}

export function ChoiceSelect({
  isDisabled,
  label,
  onChange,
  options,
  value,
}: {
  isDisabled: boolean;
  label: string;
  onChange: (value: string) => void;
  options: readonly { id: string; label: string }[];
  value: string;
}) {
  return (
    <Select fullWidth isDisabled={isDisabled} onChange={(key) => { if (typeof key === 'string') onChange(key); }} value={value === '' ? null : value}>
      <Label>{label}</Label>
      <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
      <Select.Popover>
        <ListBox>
          {options.map((option) => (
            <ListBox.Item id={option.id} key={option.id} textValue={option.label}>{option.label}<ListBox.ItemIndicator /></ListBox.Item>
          ))}
        </ListBox>
      </Select.Popover>
    </Select>
  );
}

function joinPath(base: string, relative: string): string {
  const parts = relative.split(/[\\/]/u).map((part) => part.trim()).filter((part) => part.length > 0);
  if (parts.length === 0) return base;
  const separator = base.includes('\\') && !base.includes('/') ? '\\' : '/';
  return [base.replace(/[\\/]+$/u, ''), ...parts].join(separator);
}

function addFailureMessage(failure: unknown, tr: (english: string, chinese?: string) => string): string {
  if (failure instanceof ApiError) {
    if (failure.status === 422) return tr('The downloader rejected the torrent or the credentials.', '下载器拒绝了该种子或凭据。');
    if (failure.status === 409) return tr('The downloader already has this torrent in another folder, or the downloader is disabled.', '下载器已在其他目录中存在该种子，或下载器已停用。');
    if (failure.status === 502) return tr('The downloader could not be reached.', '无法连接下载器。');
    if (failure.category === 'validation') return tr('Check the magnet link or torrent file and the sub-folder. Sub-folders cannot leave the library folder.', '请检查磁力链接或种子文件以及子目录；子目录不能超出媒体库文件夹。');
  }
  return tr('The torrent could not be added.', '无法添加种子。');
}
