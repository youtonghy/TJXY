import { Alert, Button, Description, Input, Label, TextField } from '@heroui/react';
import { Save, Trash2 } from 'lucide-react';
import { useLogoutIfAccessDenied, useNotify } from 'ra-core';
import { useEffect, useState } from 'react';

import { ApiError } from '../api/httpClient';
import { useTranslate } from '../settings/i18n';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { StatusChip } from '../ui/StatusChip';
import { ChoiceSelect } from './AddTorrentDialog';
import {
  getBtSpaceSettings,
  listBtSpaceTorrents,
  removeBtSpaceTorrent,
  saveBtSpaceSettings,
  type BtSpaceSettingsEnvelope,
  type BtSpaceTorrent,
} from './btSpaceApi';
import type { DownloadClient } from './downloadApi';

/** Administrator view of the per-user BT space: where it downloads, and every shared torrent. */
export function BtSpacePanel({ clients }: { clients: DownloadClient[] }) {
  const tr = useTranslate();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [envelope, setEnvelope] = useState<BtSpaceSettingsEnvelope>();
  const [torrents, setTorrents] = useState<BtSpaceTorrent[]>([]);
  const [loadError, setLoadError] = useState(false);
  const [refreshKey, setRefreshKey] = useState(0);
  const load = () => { setRefreshKey((key) => key + 1); };

  useEffect(() => {
    let active = true;
    void Promise.all([getBtSpaceSettings(), listBtSpaceTorrents()])
      .then(([settings, list]) => {
        if (!active) return;
        setEnvelope(settings);
        setTorrents(list);
        setLoadError(false);
      })
      .catch(async (error: unknown) => {
        if (!await logoutIfAccessDenied(error) && active) setLoadError(true);
      });
    return () => { active = false; };
  }, [logoutIfAccessDenied, refreshKey]);

  return (
    <section className="space-y-6">
      {loadError && (
        <Alert role="alert" status="danger">
          <Alert.Content><Alert.Description>{tr('BT space settings could not be loaded.', '无法加载 BT 空间设置。')}</Alert.Description></Alert.Content>
        </Alert>
      )}
      {envelope !== undefined && (
        <SettingsForm
          clients={clients}
          envelope={envelope}
          key={envelope.settings?.revision ?? 0}
          onSaved={load}
        />
      )}
      <div className="space-y-3">
        <h2 className="text-lg font-semibold">{tr('Shared torrents', '共享种子')}</h2>
        {torrents.length === 0 ? (
          <div className="rounded-lg border border-dashed border-border p-8 text-center text-sm text-muted">
            {tr('No user has added a torrent yet.', '还没有用户添加种子。')}
          </div>
        ) : (
          <ul className="divide-y divide-border rounded-lg border border-border">
            {torrents.map((torrent) => (
              <li className="flex flex-wrap items-center justify-between gap-3 p-4" key={torrent.id}>
                <div className="min-w-0 flex-1">
                  <p className="break-all font-medium">{torrent.name}</p>
                  <p className="mt-1 text-xs tabular-nums text-muted">
                    {`${String(Math.floor(torrent.progress * 1000) / 10)}% · ${torrent.infoHash}`}
                  </p>
                  <p className="mt-1 text-sm text-muted">
                    {tr('Owners', '持有者')}: {torrent.owners.length === 0 ? '—' : torrent.owners.map((owner) => owner.username).join(', ')}
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <StatusChip tone={torrent.state === 'Completed' ? 'success' : torrent.state === 'Downloading' ? 'accent' : 'warning'}>{torrent.state}</StatusChip>
                  <RemoveTorrentButton onRemoved={load} torrent={torrent} />
                </div>
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}

function SettingsForm({
  clients,
  envelope,
  onSaved,
}: {
  clients: DownloadClient[];
  envelope: BtSpaceSettingsEnvelope;
  onSaved: () => void;
}) {
  const tr = useTranslate();
  const notify = useNotify();
  const [clientId, setClientId] = useState(envelope.settings?.clientId ?? '');
  const [rootPath, setRootPath] = useState(envelope.settings?.rootPath ?? '');
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();

  const save = async () => {
    setPending(true);
    setError(undefined);
    try {
      await saveBtSpaceSettings(clientId, rootPath, envelope.settings?.revision ?? null);
      notify(tr('BT space settings saved.', 'BT 空间设置已保存。'), { type: 'success' });
      onSaved();
    } catch (reason) {
      setError(reason instanceof ApiError && reason.status === 400
        ? tr('The folder must be an existing absolute folder on the server, outside every library folder, and covered by the downloader\'s path mapping.', '文件夹必须是服务器上已存在的绝对路径，不能与任何媒体库文件夹重叠，并且要在所选下载器的路径映射范围内。')
        : reason instanceof ApiError && reason.status === 409
          ? tr('The settings changed elsewhere. Reload and try again.', '设置已被其他人修改，请刷新后重试。')
          : tr('The settings could not be saved.', '设置保存失败。'));
    } finally {
      setPending(false);
    }
  };

  return (
    <div className="space-y-4 rounded-lg border border-border p-4">
      <div>
        <h2 className="text-lg font-semibold">{tr('BT space', 'BT 空间')}</h2>
        <p className="text-sm text-muted">{tr('Users with BT access add torrents in the app. Each torrent is saved once in its own folder below this folder and shared by everyone who adds it; it never enters a media library. The downloader\'s path mapping is applied to this folder.', '开通权限的用户在前台添加种子。每个种子只在此文件夹下按哈希单独保存一份，添加同一种子的用户共享它，且不会进入媒体库。此路径会套用所选下载器的路径映射。')}</p>
      </div>
      {!envelope.encryptionAvailable && (
        <Alert status="warning"><Alert.Content><Alert.Description>{tr('Configure TJXY_CREDENTIAL_KEYRING before using the BT space.', '使用 BT 空间前，请先配置 TJXY_CREDENTIAL_KEYRING。')}</Alert.Description></Alert.Content></Alert>
      )}
      <fieldset className="grid gap-4 sm:grid-cols-2" disabled={pending}>
        <ChoiceSelect
          isDisabled={pending || clients.length === 0}
          label={tr('Downloader', '下载器')}
          onChange={setClientId}
          options={clients.map((client) => ({ id: client.id, label: client.name }))}
          value={clientId}
        />
        <TextField fullWidth>
          <Label>{tr('Download folder on this server', '本服务器上的下载文件夹')}</Label>
          <Input maxLength={1024} onChange={(event) => { setRootPath(event.currentTarget.value); }} placeholder="/srv/bt" value={rootPath} />
          <Description>{tr('Must already exist. TJXY only reads it.', '必须已存在，TJXY 只读取该文件夹。')}</Description>
        </TextField>
      </fieldset>
      {error !== undefined && <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{error}</Alert.Description></Alert.Content></Alert>}
      <Button isDisabled={clientId === '' || rootPath.trim() === ''} isPending={pending} onPress={() => { void save(); }} size="sm">
        <Save aria-hidden="true" className="size-4" />{tr('Save BT space', '保存 BT 空间')}
      </Button>
    </div>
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
