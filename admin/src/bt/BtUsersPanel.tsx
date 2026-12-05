import { Alert, Button, FieldError, Input, Label, Modal, ProgressBar, Switch, Table, TextField, Tooltip } from '@heroui/react';
import { ListFilter, Pencil } from 'lucide-react';
import { useLogoutIfAccessDenied, useNotify } from 'ra-core';
import { useState } from 'react';

import { useTranslate } from '../settings/i18n';
import { StatusChip } from '../ui/StatusChip';
import { PageError } from '../ui/SystemPages';
import { listBtUsers, saveBtUser, type BtUserSummary } from './btAdminApi';
import { formatBytes, GIB, parseCountText, parseUnitText, toUnitText } from './btFormat';
import { useBtLoad } from './useBtLoad';

export function BtUsersPanel({ onShowTorrents }: { onShowTorrents: (userId: string) => void }) {
  const tr = useTranslate();
  const { value: users, error, reload } = useBtLoad(listBtUsers);
  const [editing, setEditing] = useState<BtUserSummary | null>(null);
  if (users === null) {
    return error === null ? null : <PageError error={error} headingLevel={2} onRetry={() => { void reload(); }} />;
  }
  return (
    <section className="space-y-4">
      <p className="text-sm text-muted">{tr('Every file counts its full size for each user who keeps it in their drive. Traffic is counted per calendar month. Administrators have no quota.', '每个文件按完整大小计入保留它的每位用户。流量按自然月统计。管理员不受配额限制。')}</p>
      <Table variant="secondary">
        <Table.ScrollContainer className="overflow-auto">
          <Table.Content aria-label={tr('BT users', 'BT 用户')} className="min-w-[72rem] table-fixed">
            <Table.Header>
              <Table.Column isRowHeader>{tr('User', '用户')}</Table.Column>
              <Table.Column className="w-32">{tr('BT access', 'BT 权限')}</Table.Column>
              <Table.Column className="w-64">{tr('Storage', '容量')}</Table.Column>
              <Table.Column className="w-56">{tr('Traffic this month', '本月流量')}</Table.Column>
              <Table.Column className="w-28">{tr('Downloading', '下载中')}</Table.Column>
              <Table.Column className="w-36 text-right">{tr('Streamed (30 days)', '播放流量（30 天）')}</Table.Column>
              <Table.Column className="w-24 text-right">{tr('Actions', '操作')}</Table.Column>
            </Table.Header>
            <Table.Body>
              {users.map((user) => {
                const quota = user.effectiveQuotaBytes;
                const fraction = quota === null || quota === 0 ? (quota === 0 && user.usedBytes > 0 ? 1 : 0) : user.usedBytes / quota;
                return (
                  <Table.Row id={user.userId} key={user.userId}>
                    <Table.Cell>
                      <p className="font-medium">{user.username}</p>
                      <p className="text-xs text-muted">
                        {user.isAdmin && tr('Administrator', '管理员')}
                        {user.disabled && ` ${tr('Account disabled', '账户已停用')}`}
                      </p>
                    </Table.Cell>
                    <Table.Cell>
                      <StatusChip tone={user.enabled || user.isAdmin ? 'success' : 'neutral'}>
                        {user.enabled || user.isAdmin ? tr('Allowed', '已开通') : tr('Off', '未开通')}
                      </StatusChip>
                    </Table.Cell>
                    <Table.Cell>
                      {quota !== null && (
                        <ProgressBar aria-label={`${user.username} ${tr('storage', '容量')}`} color={fraction >= 1 ? 'danger' : fraction > 0.85 ? 'warning' : 'accent'} size="sm" value={Math.min(1, fraction) * 100}>
                          <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
                        </ProgressBar>
                      )}
                      <p className="mt-1 text-xs tabular-nums text-muted">
                        {`${formatBytes(user.usedBytes)} / ${quota === null ? tr('unlimited', '不限') : formatBytes(quota)}`}
                        {user.quotaOverride !== null && ` · ${tr('custom', '单独设置')}`}
                        {` · ${String(user.torrents)} ${tr('torrents', '个种子')}`}
                      </p>
                    </Table.Cell>
                    <Table.Cell>
                      <UsageBar label={`${user.username} ${tr('traffic', '流量')}`} limit={user.effectiveTrafficQuotaBytes} used={user.trafficUsedBytes} />
                      <p className="mt-1 text-xs tabular-nums text-muted">
                        {`${formatBytes(user.trafficUsedBytes)} / ${user.effectiveTrafficQuotaBytes === null ? tr('unlimited', '不限') : formatBytes(user.effectiveTrafficQuotaBytes)}`}
                        {user.trafficQuotaOverride !== null && ` · ${tr('custom', '单独设置')}`}
                      </p>
                    </Table.Cell>
                    <Table.Cell>
                      <span className="text-sm tabular-nums">
                        {`${String(user.active)} / ${user.effectiveMaxActive === null ? '∞' : String(user.effectiveMaxActive)}`}
                      </span>
                    </Table.Cell>
                    <Table.Cell><span className="block text-right text-sm tabular-nums">{formatBytes(user.streamBytes30Days)}</span></Table.Cell>
                    <Table.Cell>
                      <div className="flex justify-end gap-1">
                        <Tooltip>
                          <Button aria-label={`${tr('Show torrents of', '查看种子：')} ${user.username}`} isDisabled={user.torrents === 0} isIconOnly onPress={() => { onShowTorrents(user.userId); }} size="sm" variant="ghost">
                            <ListFilter aria-hidden="true" className="size-4" />
                          </Button>
                          <Tooltip.Content>{tr('Show torrents', '查看种子')}</Tooltip.Content>
                        </Tooltip>
                        <Tooltip>
                          <Button aria-label={`${tr('Edit', '编辑')} ${user.username}`} isIconOnly onPress={() => { setEditing(user); }} size="sm" variant="ghost">
                            <Pencil aria-hidden="true" className="size-4" />
                          </Button>
                          <Tooltip.Content>{tr('Edit', '编辑')}</Tooltip.Content>
                        </Tooltip>
                      </div>
                    </Table.Cell>
                  </Table.Row>
                );
              })}
            </Table.Body>
          </Table.Content>
        </Table.ScrollContainer>
      </Table>
      {editing !== null && (
        <UserDialog
          onClose={() => { setEditing(null); }}
          onSaved={() => { setEditing(null); void reload(); }}
          user={editing}
        />
      )}
    </section>
  );
}

function UserDialog({ user, onClose, onSaved }: { user: BtUserSummary; onClose: () => void; onSaved: () => void }) {
  const tr = useTranslate();
  const notify = useNotify();
  const logoutIfAccessDenied = useLogoutIfAccessDenied();
  const [enabled, setEnabled] = useState(user.enabled);
  const [quota, setQuota] = useState(toUnitText(user.quotaOverride, GIB));
  const [maxActive, setMaxActive] = useState(user.maxActiveOverride === null ? '' : String(user.maxActiveOverride));
  const [traffic, setTraffic] = useState(toUnitText(user.trafficQuotaOverride, GIB));
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const quotaBytes = parseUnitText(quota, GIB);
  const maxActiveCount = parseCountText(maxActive);
  const trafficQuotaBytes = parseUnitText(traffic, GIB);
  const invalid = quotaBytes === undefined || maxActiveCount === undefined || trafficQuotaBytes === undefined;
  const save = async () => {
    if (quotaBytes === undefined || maxActiveCount === undefined || trafficQuotaBytes === undefined) return;
    setPending(true);
    setFailed(false);
    try {
      await saveBtUser(user.userId, enabled, { quotaBytes, maxActive: maxActiveCount, trafficQuotaBytes });
      notify(tr('BT settings for the user saved.', '用户的 BT 设置已保存。'), { type: 'success' });
      onSaved();
    } catch (failure: unknown) {
      if (await logoutIfAccessDenied(failure)) return;
      setFailed(true);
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
            <Modal.Header>
              <Modal.Heading>{`${tr('BT settings for', 'BT 设置：')} ${user.username}`}</Modal.Heading>
            </Modal.Header>
            <Modal.Body>
              <fieldset className="space-y-4" disabled={pending}>
                <Switch isDisabled={user.isAdmin} isSelected={enabled || user.isAdmin} onChange={setEnabled}>
                  <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control>{tr('Allow BT downloads', '允许 BT 下载')}</Switch.Content>
                </Switch>
                <div className="grid gap-4 sm:grid-cols-2">
                  <TextField fullWidth isInvalid={quotaBytes === undefined}>
                    <Label>{tr('Storage quota (GiB)', '容量配额（GiB）')}</Label>
                    <Input inputMode="decimal" onChange={(event) => { setQuota(event.currentTarget.value); }} placeholder={tr('Default', '默认')} value={quota} />
                    <FieldError>{tr('Enter a number, or leave blank.', '请输入数字，或留空。')}</FieldError>
                  </TextField>
                  <TextField fullWidth isInvalid={maxActiveCount === undefined}>
                    <Label>{tr('Active downloads at once', '同时下载数')}</Label>
                    <Input inputMode="numeric" onChange={(event) => { setMaxActive(event.currentTarget.value); }} placeholder={tr('Default', '默认')} value={maxActive} />
                    <FieldError>{tr('Enter a whole number, or leave blank.', '请输入整数，或留空。')}</FieldError>
                  </TextField>
                  <TextField fullWidth isInvalid={trafficQuotaBytes === undefined}>
                    <Label>{tr('Monthly traffic (GiB)', '每月流量（GiB）')}</Label>
                    <Input inputMode="decimal" onChange={(event) => { setTraffic(event.currentTarget.value); }} placeholder={tr('Default', '默认')} value={traffic} />
                    <FieldError>{tr('Enter a number, or leave blank.', '请输入数字，或留空。')}</FieldError>
                  </TextField>
                </div>
                <p className="text-xs text-muted">{tr('Blank fields use the defaults from the Settings tab.', '留空则使用“设置”标签中的默认值。')}</p>
                {failed && <Alert status="danger"><Alert.Content><Alert.Description>{tr('The settings could not be saved.', '设置保存失败。')}</Alert.Description></Alert.Content></Alert>}
              </fieldset>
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

function UsageBar({ label, used, limit }: { label: string; used: number; limit: number | null }) {
  if (limit === null) return null;
  const fraction = limit === 0 ? (used > 0 ? 1 : 0) : used / limit;
  return (
    <ProgressBar aria-label={label} color={fraction >= 1 ? 'danger' : fraction > 0.85 ? 'warning' : 'accent'} size="sm" value={Math.min(1, fraction) * 100}>
      <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
    </ProgressBar>
  );
}
