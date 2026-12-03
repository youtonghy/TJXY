import { Alert, Button, Description, FieldError, Input, Label, TextField } from '@heroui/react';
import { Save } from 'lucide-react';
import { useNotify } from 'ra-core';
import { useCallback, useState } from 'react';

import { ApiError } from '../api/httpClient';
import { ChoiceSelect } from '../downloads/AddTorrentDialog';
import { listDownloadClients, type DownloadClient } from '../downloads/downloadApi';
import { useTranslate } from '../settings/i18n';
import { PageError } from '../ui/SystemPages';
import { getBtSpaceSettings, saveBtSpaceSettings, type BtSpaceSettingsEnvelope } from './btAdminApi';
import { GIB, KIB, parseCountText, parseUnitText, toUnitText } from './btFormat';
import { useBtLoad } from './useBtLoad';

async function fetchSettings(signal: AbortSignal) {
  const [envelope, clients] = await Promise.all([getBtSpaceSettings(signal), listDownloadClients(signal)]);
  return { envelope, clients: clients.items };
}

export function BtSettingsPanel() {
  const { value, error, reload } = useBtLoad(fetchSettings);
  const refresh = useCallback(() => { void reload(); }, [reload]);
  if (value === null) {
    return error === null ? null : <PageError error={error} headingLevel={2} onRetry={refresh} />;
  }
  return (
    <SettingsForm
      clients={value.clients}
      envelope={value.envelope}
      key={value.envelope.settings?.revision ?? 0}
      onSaved={refresh}
    />
  );
}

function SettingsForm({ clients, envelope, onSaved }: { clients: DownloadClient[]; envelope: BtSpaceSettingsEnvelope; onSaved: () => void }) {
  const tr = useTranslate();
  const notify = useNotify();
  const settings = envelope.settings;
  const [clientId, setClientId] = useState(settings?.clientId ?? '');
  const [rootPath, setRootPath] = useState(settings?.rootPath ?? '');
  const [quota, setQuota] = useState(toUnitText(settings?.defaults.quotaBytes ?? null, GIB));
  const [maxActive, setMaxActive] = useState(settings?.defaults.maxActive == null ? '' : String(settings.defaults.maxActive));
  const [download, setDownload] = useState(toUnitText(settings?.defaults.downloadLimit ?? null, KIB));
  const [upload, setUpload] = useState(toUnitText(settings?.defaults.uploadLimit ?? null, KIB));
  const [pending, setPending] = useState(false);
  const [failure, setFailure] = useState<string>();

  const quotaBytes = parseUnitText(quota, GIB);
  const maxActiveCount = parseCountText(maxActive);
  const downloadLimit = parseUnitText(download, KIB, { allowZero: false });
  const uploadLimit = parseUnitText(upload, KIB, { allowZero: false });
  const invalid = quotaBytes === undefined || maxActiveCount === undefined || downloadLimit === undefined || uploadLimit === undefined;

  const save = async () => {
    if (invalid) return;
    setPending(true);
    setFailure(undefined);
    try {
      await saveBtSpaceSettings(
        clientId,
        rootPath,
        { quotaBytes, maxActive: maxActiveCount, downloadLimit, uploadLimit },
        settings?.revision ?? null,
      );
      notify(tr('BT space settings saved.', 'BT 空间设置已保存。'), { type: 'success' });
      onSaved();
    } catch (reason) {
      setFailure(reason instanceof ApiError && reason.status === 400
        ? tr('The folder must be an existing absolute folder on the server, outside every library folder, and covered by the downloader\'s path mapping.', '文件夹必须是服务器上已存在的绝对路径，不能与任何媒体库文件夹重叠，并且要在所选下载器的路径映射范围内。')
        : reason instanceof ApiError && reason.status === 409
          ? tr('The settings changed elsewhere. Reload and try again.', '设置已被其他人修改，请刷新后重试。')
          : tr('The settings could not be saved.', '设置保存失败。'));
    } finally {
      setPending(false);
    }
  };

  return (
    <div className="max-w-3xl space-y-6">
      {!envelope.encryptionAvailable && (
        <Alert status="warning"><Alert.Content><Alert.Description>{tr('Configure TJXY_CREDENTIAL_KEYRING before using the BT space.', '使用 BT 空间前，请先配置 TJXY_CREDENTIAL_KEYRING。')}</Alert.Description></Alert.Content></Alert>
      )}
      <fieldset className="space-y-4 rounded-lg border border-border p-4" disabled={pending}>
        <div>
          <h2 className="text-lg font-semibold">{tr('Downloader and folder', '下载器与文件夹')}</h2>
          <p className="text-sm text-muted">{tr('Users with BT access add torrents in the app. Each torrent is saved once in its own folder below this folder and shared by everyone who adds it; it never enters a media library. The downloader\'s path mapping is applied to this folder.', '开通权限的用户在前台添加种子。每个种子只在此文件夹下按哈希单独保存一份，添加同一种子的用户共享它，且不会进入媒体库。此路径会套用所选下载器的路径映射。')}</p>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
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
            <Description>{tr('Must already exist. TJXY only writes to it to delete orphan folders.', '必须已存在。TJXY 只在删除孤立文件夹时写入。')}</Description>
          </TextField>
        </div>
      </fieldset>
      <fieldset className="space-y-4 rounded-lg border border-border p-4" disabled={pending}>
        <div>
          <h2 className="text-lg font-semibold">{tr('Defaults for users', '用户默认值')}</h2>
          <p className="text-sm text-muted">{tr('Apply to users without their own setting. Leave blank for no limit. Administrators are never limited.', '适用于没有单独设置的用户。留空表示不限制。管理员不受限制。')}</p>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <NumberText invalid={quotaBytes === undefined} label={tr('Storage quota (GiB)', '容量配额（GiB）')} onChange={setQuota} value={quota} />
          <NumberText invalid={maxActiveCount === undefined} label={tr('Active downloads at once', '同时下载数')} onChange={setMaxActive} value={maxActive} />
        </div>
      </fieldset>
      <fieldset className="space-y-4 rounded-lg border border-border p-4" disabled={pending}>
        <div>
          <h2 className="text-lg font-semibold">{tr('Speed limits for new torrents', '新种子的默认限速')}</h2>
          <p className="text-sm text-muted">{tr('Set on each torrent when it is added. Change a single torrent on the Download tasks tab.', '添加种子时应用到该种子。单个种子可在“下载任务”中修改。')}</p>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <NumberText invalid={downloadLimit === undefined} label={tr('Download (KiB/s)', '下载（KiB/s）')} onChange={setDownload} value={download} />
          <NumberText invalid={uploadLimit === undefined} label={tr('Upload (KiB/s)', '上传（KiB/s）')} onChange={setUpload} value={upload} />
        </div>
      </fieldset>
      {failure !== undefined && <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{failure}</Alert.Description></Alert.Content></Alert>}
      <Button isDisabled={clientId === '' || rootPath.trim() === '' || invalid} isPending={pending} onPress={() => { void save(); }} size="sm">
        <Save aria-hidden="true" className="size-4" />{tr('Save BT settings', '保存 BT 设置')}
      </Button>
    </div>
  );
}

function NumberText({ label, value, onChange, invalid }: { label: string; value: string; onChange: (value: string) => void; invalid: boolean }) {
  const tr = useTranslate();
  return (
    <TextField fullWidth isInvalid={invalid}>
      <Label>{label}</Label>
      <Input inputMode="decimal" onChange={(event) => { onChange(event.currentTarget.value); }} placeholder={tr('No limit', '不限')} value={value} />
      <FieldError>{tr('Enter a positive number, or leave blank.', '请输入正数，或留空。')}</FieldError>
    </TextField>
  );
}
