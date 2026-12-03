import { Alert, Button, Description, Input, Label, ListBox, Modal, Select, Switch, TextField } from '@heroui/react';
import { Eye, EyeOff, FlaskConical, Save } from 'lucide-react';
import { useLogoutIfAccessDenied, useNotify } from 'ra-core';
import { useRef, useState } from 'react';

import { ApiError } from '../api/httpClient';
import { useTranslate } from '../settings/i18n';
import {
  createDownloadClient,
  downloadClientKinds,
  testDownloadClient,
  updateDownloadClient,
  type DownloadClient,
  type DownloadClientDraft,
  type DownloadClientKind,
} from './downloadApi';

type Operation = 'save' | 'test' | null;

const kindLabels: Record<DownloadClientKind, string> = {
  Transmission: 'Transmission',
  QBittorrent: 'qBittorrent',
};

const defaultUrls: Record<DownloadClientKind, string> = {
  Transmission: 'http://192.168.1.10:9091',
  QBittorrent: 'http://192.168.1.10:8080',
};

function initialDraft(client: DownloadClient | null): DownloadClientDraft {
  return {
    name: client?.name ?? '',
    kind: client?.kind ?? 'QBittorrent',
    baseUrl: client?.baseUrl ?? '',
    username: client?.username ?? '',
    password: '',
    clientPathPrefix: client?.clientPathPrefix ?? '',
    serverPathPrefix: client?.serverPathPrefix ?? '',
    enabled: client?.enabled ?? true,
  };
}

export function DownloadClientDialog({
  client,
  isOpen,
  onClose,
  onSaved,
}: {
  /** `null` creates a new client. */
  client: DownloadClient | null;
  isOpen: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [draft, setDraft] = useState(() => initialDraft(client));
  const [showPassword, setShowPassword] = useState(false);
  const [operation, setOperation] = useState<Operation>(null);
  const [conflict, setConflict] = useState(false);
  const operationRef = useRef<Operation>(null);
  const locked = operation !== null;

  const patch = <Key extends keyof DownloadClientDraft>(key: Key, value: DownloadClientDraft[Key]) => {
    setDraft((current) => ({ ...current, [key]: value }));
  };

  const run = async (next: Exclude<Operation, null>, action: () => Promise<void>) => {
    if (operationRef.current !== null) return;
    operationRef.current = next;
    setOperation(next);
    try { await action(); } finally {
      operationRef.current = null;
      setOperation(null);
    }
  };

  const test = () => run('test', async () => {
    try {
      await testDownloadClient(draft, client?.id ?? null);
      notify(tr('The downloader accepted the connection.', '下载器连接成功。'), { type: 'success' });
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      notify(failureMessage(failure, tr), { type: 'error' });
    }
  });

  const save = () => run('save', async () => {
    try {
      if (client === null) await createDownloadClient(draft);
      else await updateDownloadClient(client.id, draft, client.revision);
      notify(tr('Downloader saved.', '下载器已保存。'), { type: 'success' });
      onSaved();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      if (failure instanceof ApiError && failure.category === 'conflict') { setConflict(true); return; }
      notify(failureMessage(failure, tr), { type: 'error' });
    }
  });

  return (
    <Modal isOpen={isOpen} onOpenChange={(open) => { if (!open && !locked) onClose(); }}>
      <Modal.Backdrop isDismissable={!locked} isKeyboardDismissDisabled={locked}>
        <Modal.Container placement="center" size="lg">
          <Modal.Dialog>
            <Modal.CloseTrigger aria-label={tr('Close', '关闭')} isDisabled={locked} />
            <Modal.Header>
              <Modal.Heading>{client === null ? tr('Add downloader', '添加下载器') : tr('Edit downloader', '编辑下载器')}</Modal.Heading>
            </Modal.Header>
            <Modal.Body>
              <fieldset className="space-y-5" disabled={locked}>
                {conflict && (
                  <Alert role="alert" status="warning">
                    <Alert.Content>
                      <Alert.Title>{tr('This downloader changed elsewhere or the name is taken', '下载器已在其他位置修改，或名称已被使用')}</Alert.Title>
                      <Alert.Description>{tr('Close this dialog, reload the list, and try again with a unique name.', '请关闭对话框并刷新列表，然后使用不重复的名称重试。')}</Alert.Description>
                    </Alert.Content>
                  </Alert>
                )}
                <div className="grid gap-4 sm:grid-cols-2">
                  <TextField fullWidth isRequired>
                    <Label>{tr('Name', '名称')}</Label>
                    <Input autoFocus maxLength={128} onChange={(event) => { patch('name', event.currentTarget.value); }} value={draft.name} />
                  </TextField>
                  <Select
                    fullWidth
                    isDisabled={locked}
                    onChange={(key) => { if (typeof key === 'string') patch('kind', key as DownloadClientKind); }}
                    value={draft.kind}
                  >
                    <Label>{tr('Type', '类型')}</Label>
                    <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
                    <Select.Popover>
                      <ListBox>
                        {downloadClientKinds.map((kind) => (
                          <ListBox.Item id={kind} key={kind} textValue={kindLabels[kind]}>{kindLabels[kind]}<ListBox.ItemIndicator /></ListBox.Item>
                        ))}
                      </ListBox>
                    </Select.Popover>
                  </Select>
                </div>
                <TextField fullWidth isRequired>
                  <Label>{tr('Web UI address', 'Web UI 地址')}</Label>
                  <Input autoComplete="off" maxLength={2048} onChange={(event) => { patch('baseUrl', event.currentTarget.value); }} placeholder={defaultUrls[draft.kind]} value={draft.baseUrl} />
                  <Description>{draft.kind === 'Transmission'
                    ? tr('The RPC path /transmission/rpc is added automatically.', '会自动补全 RPC 路径 /transmission/rpc。')
                    : tr('The address you open qBittorrent\'s Web UI with.', '即打开 qBittorrent Web UI 的地址。')}</Description>
                </TextField>
                <div className="grid gap-4 sm:grid-cols-2">
                  <TextField fullWidth>
                    <Label>{tr('Username', '用户名')}</Label>
                    <Input autoComplete="off" maxLength={256} onChange={(event) => { patch('username', event.currentTarget.value); }} value={draft.username} />
                  </TextField>
                  <TextField fullWidth>
                    <Label>{tr('Password', '密码')}</Label>
                    <div className="relative">
                      <Input
                        autoComplete="new-password"
                        className="pr-11"
                        fullWidth
                        maxLength={1024}
                        onChange={(event) => { patch('password', event.currentTarget.value); }}
                        placeholder={client === null ? '' : tr('Leave blank to keep the saved password', '留空以保留已保存的密码')}
                        type={showPassword ? 'text' : 'password'}
                        value={draft.password}
                      />
                      <Button
                        aria-label={showPassword ? tr('Hide password', '隐藏密码') : tr('Show password', '显示密码')}
                        className="absolute right-1 top-1/2 -translate-y-1/2"
                        isIconOnly
                        onPress={() => { setShowPassword((value) => !value); }}
                        size="sm"
                        variant="ghost"
                      >
                        {showPassword ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                      </Button>
                    </div>
                  </TextField>
                </div>
                <div className="space-y-3 border-t border-border pt-5">
                  <div>
                    <h3 className="text-sm font-semibold">{tr('Path mapping (optional)', '路径映射（可选）')}</h3>
                    <p className="text-sm text-muted">{tr('Needed when the downloader sees the media folders under a different path, for example inside Docker or on another machine. Leave both blank when the paths are identical.', '当下载器看到的媒体目录路径与 TJXY 不同（例如在 Docker 中或另一台机器上）时填写；两边路径一致时都留空。')}</p>
                  </div>
                  <div className="grid gap-4 sm:grid-cols-2">
                    <TextField fullWidth>
                      <Label>{tr('Path seen by TJXY', 'TJXY 看到的路径')}</Label>
                      <Input maxLength={1024} onChange={(event) => { patch('serverPathPrefix', event.currentTarget.value); }} placeholder="/mnt/media" value={draft.serverPathPrefix} />
                    </TextField>
                    <TextField fullWidth>
                      <Label>{tr('Path seen by the downloader', '下载器看到的路径')}</Label>
                      <Input maxLength={1024} onChange={(event) => { patch('clientPathPrefix', event.currentTarget.value); }} placeholder="/downloads" value={draft.clientPathPrefix} />
                    </TextField>
                  </div>
                </div>
                <Switch isSelected={draft.enabled} onChange={(value) => { patch('enabled', value); }}>
                  <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control>{tr('Enabled', '启用')}</Switch.Content>
                </Switch>
              </fieldset>
            </Modal.Body>
            <Modal.Footer>
              <Button isDisabled={locked} isPending={operation === 'test'} onPress={() => { void test(); }} variant="secondary">
                <FlaskConical className="size-4" />{tr('Test connection', '测试连接')}
              </Button>
              <Button isDisabled={locked || conflict} isPending={operation === 'save'} onPress={() => { void save(); }}>
                <Save className="size-4" />{tr('Save', '保存')}
              </Button>
            </Modal.Footer>
          </Modal.Dialog>
        </Modal.Container>
      </Modal.Backdrop>
    </Modal>
  );
}

function failureMessage(failure: unknown, tr: (english: string, chinese?: string) => string): string {
  if (failure instanceof ApiError) {
    if (failure.status === 422) return tr('The downloader rejected the username or password.', '下载器拒绝了用户名或密码。');
    if (failure.status === 502) return tr('The downloader could not be reached or answered unexpectedly.', '无法连接下载器，或下载器返回了异常响应。');
    if (failure.status === 503) return tr('Credential encryption is unavailable on the server.', '服务器未配置凭据加密。');
    if (failure.category === 'validation') return tr('Check the address, credentials, and path mapping. A new password is required when the address changes.', '请检查地址、凭据和路径映射；修改地址时需要重新输入密码。');
  }
  return tr('The downloader could not be saved or tested.', '无法保存或测试下载器。');
}
