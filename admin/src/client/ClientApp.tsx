import { Spinner, Toast } from '@heroui/react';
import { lazy, Suspense, useEffect } from 'react';
import { Navigate, Outlet, Route, Routes, useLocation, useParams } from 'react-router-dom';
import { ClientAuthProvider, useClientAuth } from './auth/ClientAuthContext';
import { ClientLoginPage } from './auth/ClientLoginPage';
import { QrApprovalPage } from './auth/QrApprovalPage';
import { safeClientDestination } from './auth/clientDestination';
import { HomePage } from './catalog/HomePage';
import { ClientShell } from './layout/ClientShell';
import { useTranslate } from '../settings/i18n';
import { ClientThemeRuntime } from './themes/ThemeRuntime';
import { prewarmStreamRoutes } from './api/streamRoutes';

const BtLayout = lazy(async () => ({ default: (await import('./bt/BtLayout')).BtLayout }));
const BtFilesPage = lazy(async () => ({ default: (await import('./bt/BtFilesPage')).BtFilesPage }));
const BtDownloadsPage = lazy(async () => ({ default: (await import('./bt/BtDownloadsPage')).BtDownloadsPage }));
const BtTrafficPage = lazy(async () => ({ default: (await import('./bt/BtTrafficPage')).BtTrafficPage }));
const BtSpacePage = lazy(async () => ({ default: (await import('./bt/BtSpacePage')).BtSpacePage }));
const BtPlayPage = lazy(async () => ({ default: (await import('./bt/BtPlayPage')).BtPlayPage }));
const AiChatPage = lazy(async () => ({ default: (await import('./ai/AiChatPage')).AiChatPage }));
const IptvPage = lazy(async () => ({ default: (await import('./iptv/IptvPage')).IptvPage }));
const IptvPlayerPage = lazy(async () => ({ default: (await import('./iptv/IptvPlayerPage')).IptvPlayerPage }));
const ItemPage = lazy(async () => ({ default: (await import('./catalog/ItemPage')).ItemPage }));
const LibrariesPage = lazy(async () => ({ default: (await import('./catalog/LibrariesPage')).LibrariesPage }));
const LibraryPage = lazy(async () => ({ default: (await import('./catalog/LibraryPage')).LibraryPage }));
const PlayerPage = lazy(async () => ({ default: (await import('./playback/PlayerPage')).PlayerPage }));
const ProfilePage = lazy(async () => ({ default: (await import('./profile/ProfilePage')).ProfilePage }));
const RankingsPage = lazy(async () => ({ default: (await import('./rankings/RankingsPage')).RankingsPage }));
const SearchPage = lazy(async () => ({ default: (await import('./catalog/SearchPage')).SearchPage }));

/** Old links to one torrent now open its files in the player page. */
function BtLegacyRedirect() {
  const { id = '' } = useParams();
  return <Navigate replace to={`/app/bt/play/${id}`} />;
}

export function ClientApp() {
  return <ClientThemeRuntime><ClientAuthProvider><Suspense fallback={<ClientRouteLoading />}><Routes><Route element={<ClientLoginPage />} path="login" /><Route element={<ClientRouteGuard />}><Route element={<ClientShellLayout />}><Route index element={<HomePage />} /><Route element={<HomePage />} path="home" /><Route element={<LibrariesPage />} path="libraries" /><Route element={<LibraryPage />} path="libraries/:id" /><Route element={<SearchPage />} path="search" /><Route element={<RankingsPage />} path="rankings" /><Route element={<IptvPage />} path="iptv" /><Route element={<IptvPlayerPage />} path="iptv/:slug" /><Route element={<AiChatPage />} path="ai" /><Route element={<BtLayout />} path="bt"><Route index element={<Navigate replace to="files" />} /><Route element={<BtFilesPage />} path="files" /><Route element={<BtFilesPage />} path="files/:folderId" /><Route element={<BtDownloadsPage />} path="downloads" /><Route element={<BtTrafficPage />} path="traffic" /><Route element={<BtSpacePage />} path="space" /></Route><Route element={<BtPlayPage />} path="bt/play/:torrentId" /><Route element={<BtLegacyRedirect />} path="bt/:id" /><Route element={<ProfilePage />} path="profile" /><Route element={<QrApprovalPage />} path="profile/authorize" /><Route element={<ItemPage />} path="items/:id" /><Route element={<PlayerPage />} path="play/:id" /></Route></Route><Route element={<Navigate replace to="/app/" />} path="*" /></Routes></Suspense><Toast.Provider placement="bottom end" /></ClientAuthProvider></ClientThemeRuntime>;
}

function ClientRouteLoading() { const tr = useTranslate(); return <div className="flex min-h-72 items-center justify-center" role="status"><Spinner aria-label={tr('Loading page', '正在加载页面')} color="accent" /></div>; }

function ClientShellLayout() { return <ClientShell><Outlet /></ClientShell>; }

/** Rebuilds every protected page per account, so a page never shows the previous account's data. */
export function ClientRouteGuard() { const { user, isLoading } = useClientAuth(); const location = useLocation(); const tr = useTranslate(); const userId = user?.Id; useEffect(() => { if (!userId) return; prewarmStreamRoutes(); const onVisible = () => { if (document.visibilityState === 'visible') prewarmStreamRoutes(); }; window.addEventListener('online', prewarmStreamRoutes); document.addEventListener('visibilitychange', onVisible); return () => { window.removeEventListener('online', prewarmStreamRoutes); document.removeEventListener('visibilitychange', onVisible); }; }, [userId]); if (isLoading) return <div className="flex min-h-screen items-center justify-center"><Spinner aria-label={tr('Loading account', '正在加载账户')} /></div>; if (!user) return <Navigate replace state={{ from: location.pathname + location.search }} to={`/login?redirect=${encodeURIComponent(safeClientDestination(location.pathname + location.search))}`} />; return <Outlet key={user.Id} />; }
