import { Card, ListBox, Select, Table } from '@heroui/react';
import { useCallback, useState } from 'react';

import { useTranslate } from '../settings/i18n';
import { PageError } from '../ui/SystemPages';
import { BtTrafficChart } from './BtTrafficChart';
import { getBtTraffic } from './btAdminApi';
import { formatBytes } from './btFormat';
import { useBtLoad } from './useBtLoad';

const RANGES = [7, 30, 90, 365] as const;

export function BtTrafficPanel() {
  const tr = useTranslate();
  const [days, setDays] = useState<number>(30);
  const fetcher = useCallback((signal: AbortSignal) => getBtTraffic(days, signal), [days]);
  const { value: traffic, error, reload } = useBtLoad(fetcher);
  const totals = traffic?.days.reduce(
    (sum, day) => ({
      downloaded: sum.downloaded + day.downloadedBytes,
      uploaded: sum.uploaded + day.uploadedBytes,
      stream: sum.stream + day.streamBytes,
    }),
    { downloaded: 0, uploaded: 0, stream: 0 },
  );
  return (
    <section className="space-y-6">
      <Select
        aria-label={tr('Period', '时段')}
        className="w-44"
        onChange={(key) => { const next = RANGES.find((item) => String(item) === key); if (next !== undefined) setDays(next); }}
        value={String(days)}
      >
        <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
        <Select.Popover>
          <ListBox>
            {RANGES.map((item) => {
              const label = `${tr('Last', '最近')} ${String(item)} ${tr('days', '天')}`;
              return <ListBox.Item id={String(item)} key={item} textValue={label}>{label}<ListBox.ItemIndicator /></ListBox.Item>;
            })}
          </ListBox>
        </Select.Popover>
      </Select>
      {traffic === null || totals === undefined ? (
        error !== null && <PageError error={error} headingLevel={2} onRetry={() => { void reload(); }} />
      ) : (
        <>
          <div className="grid gap-4 sm:grid-cols-3">
            <Total label={tr('Downloaded', '下载')} value={totals.downloaded} />
            <Total label={tr('Uploaded', '上传')} value={totals.uploaded} />
            <Total label={tr('Streamed to users', '用户播放')} value={totals.stream} />
          </div>
          <BtTrafficChart days={traffic.days} />
          <div className="space-y-3">
            <h2 className="text-lg font-semibold">{tr('Traffic by user', '按用户统计流量')}</h2>
            {traffic.users.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border p-6 text-center text-sm text-muted">{tr('No user traffic in this period.', '这段时间没有用户流量。')}</div>
            ) : (
              <Table variant="secondary">
                <Table.ScrollContainer className="overflow-auto">
                  <Table.Content aria-label={tr('Traffic by user', '按用户统计流量')} className="min-w-[36rem]">
                    <Table.Header>
                      <Table.Column isRowHeader>{tr('User', '用户')}</Table.Column>
                      <Table.Column className="text-right">{tr('Downloaded', '下载')}</Table.Column>
                      <Table.Column className="text-right">{tr('Uploaded', '上传')}</Table.Column>
                      <Table.Column className="text-right">{tr('Played / downloaded', '播放 / 下载')}</Table.Column>
                    </Table.Header>
                    <Table.Body>
                      {traffic.users.map((user) => (
                        <Table.Row id={user.userId} key={user.userId}>
                          <Table.Cell>{user.username ?? tr('Deleted user', '已删除的用户')}</Table.Cell>
                          <Table.Cell><span className="block text-right tabular-nums">{formatBytes(user.downloadedBytes)}</span></Table.Cell>
                          <Table.Cell><span className="block text-right tabular-nums">{formatBytes(user.uploadedBytes)}</span></Table.Cell>
                          <Table.Cell><span className="block text-right tabular-nums">{formatBytes(user.streamBytes)}</span></Table.Cell>
                        </Table.Row>
                      ))}
                    </Table.Body>
                  </Table.Content>
                </Table.ScrollContainer>
              </Table>
            )}
          </div>
        </>
      )}
    </section>
  );
}

function Total({ label, value }: { label: string; value: number }) {
  return (
    <Card>
      <Card.Header>
        <Card.Description>{label}</Card.Description>
        <Card.Title className="tabular-nums">{formatBytes(value)}</Card.Title>
      </Card.Header>
    </Card>
  );
}
