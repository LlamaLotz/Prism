import { useEffect, useSyncExternalStore } from 'react';
import { appController } from '../services/appController';
import './agent.css';

/**
 * Non-blocking floating autonomy HUD. Visible while the agent drives the UI;
 * Escape (captured) or the Stop button aborts the controller immediately.
 */
export function AgentHud() {
  const snapshot = useSyncExternalStore(
    appController.subscribe,
    appController.getSnapshot,
    appController.getSnapshot,
  );

  useEffect(() => {
    if (!snapshot.controlling && !snapshot.stopped) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      appController.stop();
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [snapshot.controlling, snapshot.stopped]);

  if (!snapshot.controlling) return null;

  return (
    <>
      <div className="agent-control-edge" aria-hidden="true" data-agent-edge />
      <div className="agent-control-hud" data-agent-hud role="status" aria-live="polite">
        <span className="agent-control-dot" aria-hidden="true" />
        <span className="agent-control-text">Agent controlling Prism · Press Esc to stop</span>
        {snapshot.action && <span className="agent-control-action" data-agent-action>{snapshot.action}</span>}
        <button type="button" className="agent-control-stop" onClick={() => appController.stop()}>
          Stop
        </button>
      </div>
    </>
  );
}

export default AgentHud;
