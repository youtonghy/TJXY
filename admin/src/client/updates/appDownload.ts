import type { ClientPlatform, ClientRelease } from '../../clientReleases/clientReleaseApi';

/** Preferred architecture per platform when the browser does not say. */
const DEFAULT_ARCH: Record<ClientPlatform, string> = { windows: 'x64', macos: 'arm64', linux: 'x64', android: 'universal', ios: 'universal' };

/**
 * Platform of the current browser, or `null` when unknown. iPadOS Safari reports a Mac user agent,
 * so a touch-capable "Mac" counts as iOS.
 */
export function detectPlatform(userAgent: string, maxTouchPoints = 0): ClientPlatform | null {
  if (/iPhone|iPad|iPod/u.test(userAgent)) return 'ios';
  if (userAgent.includes('Macintosh') && maxTouchPoints > 1) return 'ios';
  if (userAgent.includes('Android')) return 'android';
  if (userAgent.includes('Windows')) return 'windows';
  if (/Macintosh|Mac OS X/u.test(userAgent)) return 'macos';
  if (/Linux|X11/u.test(userAgent)) return 'linux';
  return null;
}

/** Picks the package to recommend first, then lists the rest by platform. */
export function orderReleases(items: ClientRelease[], platform: ClientPlatform | null): ClientRelease[] {
  const rank = (item: ClientRelease) => (item.platform === platform ? 0 : 2) + (item.arch === DEFAULT_ARCH[item.platform] || item.arch === 'universal' ? 0 : 1);
  return [...items].sort((left, right) => rank(left) - rank(right) || left.platform.localeCompare(right.platform) || left.arch.localeCompare(right.arch));
}
