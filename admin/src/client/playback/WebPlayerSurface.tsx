import type { ReactNode, RefObject } from 'react';

interface WebPlayerSurfaceProps {
  videoRef: RefObject<HTMLVideoElement | null>;
  src?: string;
  title: string;
  subtitles: ReactNode;
  onCanPlay: () => void;
  onEnded: () => void;
  onError: () => void;
  onLoadedMetadata: () => void;
  onPause: () => void;
  onPlay: () => void;
  onPlaying?: () => void;
  onTimeUpdate: () => void;
  onWaiting?: () => void;
}

export function WebPlayerSurface({
  videoRef,
  src,
  title,
  subtitles,
  onCanPlay,
  onEnded,
  onError,
  onLoadedMetadata,
  onPause,
  onPlay,
  onPlaying,
  onTimeUpdate,
  onWaiting,
}: WebPlayerSurfaceProps) {
  return (
    <video
      aria-label={title}
      autoPlay
      className="aspect-video w-full object-contain"
      controls
      onCanPlay={onCanPlay}
      onEnded={onEnded}
      onError={onError}
      onLoadedMetadata={onLoadedMetadata}
      onPause={onPause}
      onPlay={onPlay}
      onPlaying={onPlaying}
      onTimeUpdate={onTimeUpdate}
      onWaiting={onWaiting}
      playsInline
      ref={videoRef}
      src={src}
    >
      {subtitles}
    </video>
  );
}
