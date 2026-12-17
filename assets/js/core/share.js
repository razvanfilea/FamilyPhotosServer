// Share with the Web Share API, like the app: download the files, then open the share sheet.

import { isAbortError } from './api.js';
import { toast } from './toast.js';
import { t } from './strings.js';

/** Whether the browser can share files (mostly phones) */
export function canShareFiles() {
    return typeof navigator.canShare === 'function'
        && navigator.canShare({ files: [new File([''], 'photo.jpg', { type: 'image/jpeg' })] });
}

function showBusy(button) {
    const icon = button.querySelector('svg');
    const spinner = document.createElement('span');
    spinner.className = 'loading loading-spinner';
    spinner.setAttribute('aria-hidden', 'true');
    if (icon) spinner.style.width = `${icon.getBoundingClientRect().width}px`;
    icon?.replaceWith(spinner);
    button.setAttribute('aria-busy', 'true');
    return () => {
        if (icon) spinner.replaceWith(icon);
        button.removeAttribute('aria-busy');
    };
}

async function openSheet(files, failed) {
    try {
        await navigator.share({ files });
    } catch (error) {
        if (!isAbortError(error)) toast(failed, { type: 'error' });
    }
}

/**
 * The browser only opens the sheet shortly after a tap: when the download took longer, a toast's
 * Share button opens it with the downloaded files.
 * @param {HTMLElement} button shows a spinner while downloading
 * @param {() => Promise<File[]>} download
 * @param {string} failed the error message
 */
export async function shareFiles(button, download, failed) {
    if (button.getAttribute('aria-busy') === 'true') return;
    const done = showBusy(button);
    let files;
    try {
        files = await download();
    } catch {
        toast(failed, { type: 'error' });
        return;
    } finally {
        done();
    }
    if (!navigator.canShare({ files })) {
        toast(failed, { type: 'error' });
        return;
    }
    const offerShare = () => toast(t('readyToShare'), {
        action: { label: t('share'), onClick: () => openSheet(files, failed) },
        timeout: 30000,
    });
    if (navigator.userActivation?.isActive === false) {
        offerShare();
        return;
    }
    try {
        await navigator.share({ files });
    } catch (error) {
        if (error instanceof Error && error.name === 'NotAllowedError') offerShare();
        else if (!isAbortError(error)) toast(failed, { type: 'error' });
    }
}
