// Isolated startup splash fixture. Loads the real SplashScreen with no Tauri
// bridge, records its lifecycle events and lets a spec flip the boot state.
import { StrictMode, useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { SplashScreen } from '../../src/components/SplashScreen';
import '../../src/index.css';

const query = new URLSearchParams(location.search);
const initialLoading = query.get('loading') !== '0';
const initialVisible = query.get('visible') !== '0';
const logo = query.get('logo') ?? undefined;
const strict = query.get('strict') === '1';

type SplashEvent = {
  type: 'module' | 'mount' | 'loading' | 'fadeStart' | 'finish';
  t: number;
  value?: boolean;
};

const events: SplashEvent[] = [];
const record = (type: SplashEvent['type'], value?: boolean) =>
  events.push({ type, t: performance.now(), value });
record('module');

const harness = {
  events,
  loading: initialLoading,
  visible: initialVisible,
  setLoading: (_value: boolean) => {},
  setVisible: (_value: boolean) => {},
  /** Settings arriving with another icon. */
  setLogo: (_value: string) => {},
};
Object.assign(window, { splashHarness: harness });

function SplashHarness() {
  const [visible, setVisible] = useState(initialVisible);
  const [loading, setLoadingState] = useState(initialLoading);
  const [icon, setIcon] = useState(logo);
  harness.setLogo = setIcon;

  const setLoading = (value: boolean) => {
    record('loading', value);
    setLoadingState(value);
  };

  harness.loading = loading;
  harness.visible = visible;
  harness.setLoading = setLoading;
  harness.setVisible = (value: boolean) => setVisible(value);

  useEffect(() => {
    record('mount');
  }, []);

  return (
    <div style={{ position: 'fixed', inset: 0, background: '#000' }}>
      {visible ? (
        <SplashScreen
          isLoading={loading}
          logo={icon}
          onFadeStart={() => record('fadeStart')}
          onFinish={() => {
            record('finish');
            setVisible(false);
          }}
        />
      ) : (
        <div data-testid="splash-finished">finished</div>
      )}
    </div>
  );
}

createRoot(document.getElementById('root')!).render(
  strict ? (
    <StrictMode>
      <SplashHarness />
    </StrictMode>
  ) : (
    <SplashHarness />
  ),
);
