import type { ReactNode } from 'react';
import { SplashScreen } from './SplashScreen';
import { splashStore, useSplash } from './splashStore';

/** The app, with the startup splash beside it rather than inside it. */
export function SplashShell({ children, onFirstFrame }: { children: ReactNode; onFirstFrame?: () => void }) {
  const { loading, logo, gone } = useSplash();
  return (
    <>
      {children}
      {!gone && (
        <SplashScreen
          isLoading={loading}
          logo={logo}
          onFirstFrame={onFirstFrame}
          onFadeStart={splashStore.reveal}
          onFinish={splashStore.finish}
        />
      )}
    </>
  );
}
