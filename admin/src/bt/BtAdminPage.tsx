import { Tabs } from '@heroui/react';
import { Activity, FolderTree, HardDriveDownload, LayoutGrid, Settings2, UsersRound } from 'lucide-react';
import { useState, type Key } from 'react';

import { useTranslate } from '../settings/i18n';
import { PageHeader } from '../ui/PageHeader';
import { BtFilesPanel } from './BtFilesPanel';
import { BtOverviewPanel } from './BtOverviewPanel';
import { BtSettingsPanel } from './BtSettingsPanel';
import { BtTorrentsPanel } from './BtTorrentsPanel';
import { BtTrafficPanel } from './BtTrafficPanel';
import { BtUsersPanel } from './BtUsersPanel';

const tabs = ['overview', 'torrents', 'files', 'users', 'traffic', 'settings'] as const;
type Tab = typeof tabs[number];

/** Administrator console for the per-user BT space. */
export function BtAdminPage() {
  const tr = useTranslate();
  const [tab, setTab] = useState<Tab>('overview');
  const [fileTorrentId, setFileTorrentId] = useState<string | null>(null);
  const [userFilter, setUserFilter] = useState<string>('');

  const labels: Record<Tab, [string, typeof Activity]> = {
    overview: [tr('Overview', '概览'), LayoutGrid],
    torrents: [tr('Download tasks', '下载任务'), HardDriveDownload],
    files: [tr('Files', '文件'), FolderTree],
    users: [tr('Users', '用户'), UsersRound],
    traffic: [tr('Traffic', '流量'), Activity],
    settings: [tr('Settings', '设置'), Settings2],
  };

  return (
    <div className="space-y-6">
      <PageHeader
        description={tr('Torrents users add in the app, the files they share, quotas, speed limits and traffic.', '管理用户在前台添加的种子、共享文件、容量配额、限速和流量。')}
        title={tr('BT management', 'BT 管理')}
      />
      <Tabs aria-label={tr('BT management', 'BT 管理')} className="gap-5" onSelectionChange={(key: Key) => { setTab(tabs.find((item) => item === key) ?? 'overview'); }} selectedKey={tab}>
        <Tabs.ListContainer className="w-full overflow-x-auto">
          <Tabs.List className="w-fit">
            {tabs.map((id) => {
              const [label, Icon] = labels[id];
              return (
                <Tabs.Tab className="h-10 gap-2 whitespace-nowrap px-4" id={id} key={id}>
                  <Icon aria-hidden="true" className="size-4" />{label}<Tabs.Indicator />
                </Tabs.Tab>
              );
            })}
          </Tabs.List>
        </Tabs.ListContainer>
        <Tabs.Panel className="mt-0 p-0" id={tab} key={tab}>
          {tab === 'overview' && <BtOverviewPanel />}
          {tab === 'torrents' && (
            <BtTorrentsPanel
              initialUserId={userFilter}
              onShowFiles={(id) => { setFileTorrentId(id); setTab('files'); }}
            />
          )}
          {tab === 'files' && <BtFilesPanel initialTorrentId={fileTorrentId} onSelect={setFileTorrentId} />}
          {tab === 'users' && <BtUsersPanel onShowTorrents={(userId) => { setUserFilter(userId); setTab('torrents'); }} />}
          {tab === 'traffic' && <BtTrafficPanel />}
          {tab === 'settings' && <BtSettingsPanel />}
        </Tabs.Panel>
      </Tabs>
    </div>
  );
}
