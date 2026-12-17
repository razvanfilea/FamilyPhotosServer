// The change date dialog (the app's ChangeDateDialog), opened from the viewer's info panel:
//
//     const photos = await openChangeDateDialog({
//         createdAt: photo.created_at,
//         onConfirm: (createdAt) => postJson('/api/photos/date', { photo_ids: [id], created_at: createdAt }, { silent: true }),
//     });
//
// The time is in the server's time zone, like every date on the web. It resolves to what `onConfirm` returned, or null when cancelled
// or nothing changed. If `onConfirm` throws, its message is shown and the dialog stays open. The markup is
// templates/dialogs/change_date.html.

import { closeDialog, openDialog } from '../core/dialog.js';
import { t } from '../core/strings.js';
import { fromZoned, zonedParts } from '../core/time-zone.js';

/** Clocks that run ahead, as the server allows */
const MAX_FUTURE_MS = 24 * 60 * 60 * 1000;

const pad = (n) => String(n).padStart(2, '0');

/** `YYYY-MM-DDTHH:MM` in the server's time zone, the value of a datetime-local input */
export function toInputValue(unix) {
    const { year, month, day, hour, minute } = zonedParts(unix);
    return `${year}-${pad(month)}-${pad(day)}T${pad(hour)}:${pad(minute)}`;
}

/** @returns {number|null} Unix seconds, or null for an empty or invalid value */
export function fromInputValue(value) {
    if (!/^\d{4,}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(value)) return null;
    // Date.parse rejects impossible dates like 2024-13-40
    if (Number.isNaN(Date.parse(`${value}:00Z`))) return null;
    const [year, month, day, hour, minute] = value.split(/[-T:]/).map(Number);
    return fromZoned(year, month, day, hour, minute);
}

/**
 * @template T
 * @param {{createdAt: number, onConfirm: (createdAt: number) => Promise<T>}} options
 * @returns {Promise<T|null>}
 */
export function openChangeDateDialog({ createdAt, onConfirm }) {
    const template = /** @type {HTMLTemplateElement} */ (document.getElementById('change-date-dialog-template'));
    const fragment = /** @type {DocumentFragment} */ (template.content.cloneNode(true));
    const slot = (name) => fragment.querySelector(`[data-slot="${name}"]`);
    const form = /** @type {HTMLFormElement} */ (fragment.querySelector('form'));
    const input = /** @type {HTMLInputElement} */ (slot('input'));
    const confirmButton = /** @type {HTMLButtonElement} */ (slot('confirm'));
    const cancelButton = /** @type {HTMLButtonElement} */ (slot('cancel'));
    const error = slot('error');

    const initial = toInputValue(createdAt);
    input.value = initial;
    input.max = toInputValue(Math.floor((Date.now() + MAX_FUTURE_MS) / 1000));

    const dialog = document.getElementById('app-dialog');
    const backdrop = /** @type {HTMLButtonElement} */ (dialog.querySelector('.modal-backdrop button'));
    let busy = false;
    let result = null;

    const preventDismiss = (event) => {
        if (busy) event.preventDefault();
    };

    function setBusy(value) {
        busy = value;
        confirmButton.disabled = value;
        cancelButton.disabled = value;
        backdrop.disabled = value;
        input.disabled = value;
    }

    function showError(message) {
        error.textContent = message;
        error.hidden = false;
        input.setAttribute('aria-invalid', 'true');
    }

    input.addEventListener('input', () => {
        error.hidden = true;
        input.removeAttribute('aria-invalid');
    });
    cancelButton.addEventListener('click', () => closeDialog());
    form.addEventListener('submit', async (event) => {
        event.preventDefault();
        if (busy) return;
        if (input.value === initial) {
            closeDialog();
            return;
        }
        const chosen = fromInputValue(input.value);
        if (chosen === null) {
            showError(t('invalidDate'));
            return;
        }
        setBusy(true);
        try {
            result = await onConfirm(chosen);
            setBusy(false);
            closeDialog('confirm');
        } catch (failure) {
            setBusy(false);
            result = null;
            showError((failure instanceof Error && failure.message) || t('genericError'));
        }
    });

    return new Promise((resolve) => {
        dialog.addEventListener('cancel', preventDismiss);
        openDialog({
            node: fragment,
            onClose: () => {
                dialog.removeEventListener('cancel', preventDismiss);
                backdrop.disabled = false;
                resolve(result);
            },
        });
        input.focus();
    });
}
