import { Alert, Card, ProgressBar, Tabs } from '@heroui/react';
import { useEffect, useState, type Key } from 'react';

import { BtTrafficChart } from '../../bt/BtTrafficChart';
import { formatBytes } from '../../bt/btFormat';
import { useTranslate } from '../../settings/i18n';
import { getBtTraffic, type BtOwnTraffic } from './btApi';
import { btErrorMessage } from './btMessages';

const RANGES = [7, 30, 90] as const;

export function BtTrafficPage() {
  const tr = useTranslate();
  const [days, setDays] = useState<number>(30);
  const [traffic, setTraffic] = useState<BtOwnTraffic>();
  const [error, setError] = useState<unknown>();

  useEffect(() => {
    let active = true;
    void getBtTraffic(days)
      .then((next) => { if (active) { setTraffic(next); setError(undefined); } })
      .catch((reason: unknown) => { if (active) setError(reason); });
    return () => { active = false; };
  }, [days]);

  if (traffic === undefined) {
    return error === undefined ? null : <Alert role="alert" status="danger"><Alert.Content><Alert.Description>{btErrorMessage(error, tr)}</Alert.Description></Alert.Content></Alert>;
  }
  const limit = traffic.exempt ? null : traffic.quotaBytes;
  const fraction = limit === null ? 0 : limit === 0 ? 1 : Math.min(1, traffic.monthUsedBytes / limit);
  const totals = traffic.days.reduce(
    (sum, day) => ({ downloaded: sum.downloaded + day.downloadedBytes, uploaded: sum.uploaded + day.uploadedBytes, stream: sum.stream + day.streamBytes }),
    { downloaded: 0, uploaded: 0, stream: 0 },
  );
  return (
    <div className="space-y-6">
      <Card>
        <Card.Header>
          <Card.Description>{tr('Used this month', '本月已用')}</Card.Description>
          <Card.Title className="text-2xl tabular-nums">
            {formatBytes(traffic.monthUsedBytes)}
            <span className="text-base font-normal text-muted">{` / ${limit === null ? tr('unlimited', '不限') : formatBytes(limit)}`}</span>
          </Card.Title>
        </Card.Header>
        <Card.Content className="space-y-2">
          {limit !== null && (
            <ProgressBar aria-label={tr('Traffic used this month', '本月流量使用')} color={fraction >= 1 ? 'danger' : fraction > 0.85 ? 'warning' : 'accent'} size="sm" value={fraction * 100}>
              <ProgressBar.Track><ProgressBar.Fill /></ProgressBar.Track>
            </ProgressBar>
          )}
          <p className="text-sm text-muted">
            {traffic.exempt
              ? tr('Administrators have no traffic limit.', '管理员不受流量限制。')
              : tr(`Counts what your downloads fetch plus what you play or download from the drive. It starts again on ${traffic.resetsOn} (UTC).`, `统计你的下载任务所下载的数据，加上你在网盘中播放或下载的数据。将于 ${traffic.resetsOn}（UTC）重新计算。`)}
          </p>
          {limit !== null && fraction >= 1 && (
            <p className="text-sm text-warning">{tr('Your downloads are paused until then. Files already downloaded stay available.', '在此之前你的下载会暂停，已下载的文件仍可使用。')}</p>
          )}
        </Card.Content>
      </Card>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-lg font-semibold">{tr('History', '历史')}</h2>
        <Tabs aria-label={tr('Period', '时段')} onSelectionChange={(key: Key) => { const next = RANGES.find((item) => String(item) === key); if (next !== undefined) setDays(next); }} selectedKey={String(days)}>
          <Tabs.ListContainer>
            <Tabs.List>
              {RANGES.map((item) => (
                <Tabs.Tab className="whitespace-nowrap px-3" id={String(item)} key={item}>{tr(`${String(item)} days`, `${String(item)} 天`)}<Tabs.Indicator /></Tabs.Tab>
              ))}
            </Tabs.List>
          </Tabs.ListContainer>
        </Tabs>
      </div>
      <div className="grid gap-4 sm:grid-cols-3">
        <Total label={tr('Downloaded', '下载')} value={totals.downloaded} />
        <Total label={tr('Uploaded (not counted)', '上传（不计入）')} value={totals.uploaded} />
        <Total label={tr('Played and downloaded from the drive', '网盘播放与下载')} value={totals.stream} />
      </div>
      <BtTrafficChart
        days={traffic.days}
        description={tr('Your share of the downloads, the upload while seeding, and what you played or downloaded (UTC days).', '你分摊的下载量、做种时的上传量，以及你播放或下载的数据（按 UTC 日期）。')}
        streamLabel={tr('Played / downloaded', '播放 / 下载')}
      />
    </div>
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
