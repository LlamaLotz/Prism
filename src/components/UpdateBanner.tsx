import React, { useEffect, useState } from 'react';
import { toast } from '../services/toast';
import {
  checkForAppUpdate,
  downloadAndInstallAppUpdate,
  type UpdateStatus,
} from '../services/updater';
import { tauriAPI } from '../types';
import { createErrorDetails } from '../utils/errors';

const UPDATE_TOAST_KEY = 'app-update';

/**
 * Background update checks. Notices surface through the Toast Message Center
 * (with Install / Relaunch actions) instead of a fixed right-top banner that
 * collided with the toolbar and layout-pushing chrome.
 */
export const UpdateBanner: React.FC = () => {
  const [status, setStatus] = useState<UpdateStatus>({ state: 'idle' });

  useEffect(() => {
    // Keep regular browser/Vite previews free of updater IPC calls.
    if (!('__TAURI_INTERNALS__' in window)) return;

    let cancelled = false;
    setStatus({ state: 'checking' });
    checkForAppUpdate()
      .then((update) => {
        if (cancelled) return;
        setStatus(update ? { state: 'available', update } : { state: 'idle' });
      })
      .catch((error) => {
        if (cancelled) return;
        // Update checks are best-effort. Offline users should not see an
        // error notice; keep the failure in diagnostics and leave the app
        // usable.
        console.warn('[updater] update check failed:', error);
        setStatus({ state: 'idle' });
      });

    return () => {
      cancelled = true;
    };
  }, []);

  const install = async () => {
    if (status.state !== 'available') return;
    const update = status.update;
    setStatus({ state: 'downloading', update, downloaded: 0 });
    try {
      await downloadAndInstallAppUpdate(update, (downloaded, total) => {
        setStatus({ state: 'downloading', update, downloaded, total });
      });
      setStatus({ state: 'installed', version: update.version });
    } catch (error) {
      console.error('[updater] install failed:', error);
      const details = createErrorDetails(error, 'The update could not be installed.');
      setStatus({ state: 'error', message: details.human });
    }
  };

  useEffect(() => {
    switch (status.state) {
      case 'available':
        toast.info(`Prism ${status.update.version} is ready to install.`, {
          key: UPDATE_TOAST_KEY,
          title: 'Update available',
          action: {
            label: 'Install',
            onClick: () => {
              void install();
            },
          },
        });
        break;
      case 'downloading': {
        const percent =
          status.total && status.total > 0
            ? Math.min(100, Math.round((status.downloaded / status.total) * 100))
            : 0;
        toast.info(
          status.total
            ? `Downloading Prism ${status.update.version} · ${percent}%`
            : `Preparing Prism ${status.update.version}…`,
          { key: UPDATE_TOAST_KEY, title: 'Updating Prism', durationMs: 0, dismissible: false },
        );
        break;
      }
      case 'installed':
        toast.success(`Prism ${status.version} installed. Restart to finish.`, {
          key: UPDATE_TOAST_KEY,
          title: 'Update installed',
          action: {
            label: 'Relaunch',
            onClick: () => {
              void tauriAPI.relaunchApp().catch((error) => {
                console.error('[updater] relaunch failed:', error);
              });
            },
          },
        });
        break;
      case 'error':
        toast.error(status.message, {
          key: UPDATE_TOAST_KEY,
          title: 'Update failed',
        });
        break;
      default:
        toast.dismissKey(UPDATE_TOAST_KEY);
        break;
    }
    // `install` reads the current status; status changes drive every notice.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status]);

  return null;
};
