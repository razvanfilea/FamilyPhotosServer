// "Add photos" on the page of a link that can upload: the picked files go to `POST /api/s/{token}/upload`
// through the upload page's queue (3 at a time, retries) and transport. A status card shows the progress;
// once it's done, "Done" reloads the page so the new photos show in the grid.

import { register } from '../core/registry.js';
import { plural } from '../core/format.js';
import { isMedia } from '../upload/files.js';
import { UploadQueue } from '../upload/queue.js';
import { sendFile, uploadErrorMessage } from '../upload/transport.js';

const ERRORS = {
    noPermission: 'This link can no longer add photos',
    tooLarge: 'The file is too large',
    network: 'No connection to the server',
    generic: "Couldn't add the file",
};

register('link-upload', (input) => {
    const url = input.dataset.uploadUrl;
    const maxSize = Number(input.dataset.maxFileSize);
    const status = /** @type {HTMLElement} */ (document.querySelector('[data-role="link-upload-status"]'));
    const part = (role) => /** @type {HTMLElement} */ (status.querySelector(`[data-role="${role}"]`));
    const progress = /** @type {HTMLProgressElement} */ (part('progress'));
    const cancelButton = /** @type {HTMLButtonElement} */ (status.querySelector('[data-action="cancel"]'));
    const doneButton = /** @type {HTMLButtonElement} */ (status.querySelector('[data-action="done"]'));

    /** @type {any[]} */
    let items = [];
    let frame = 0;

    const queue = new UploadQueue({
        async send(item, { signal, onProgress }) {
            const query = new URLSearchParams();
            if (item.file.lastModified > 0) {
                query.set('fallback_time', String(Math.floor(item.file.lastModified / 1000)));
            }
            const { status: code, body } = await sendFile(`${url}?${query}`, item.file, { signal, onProgress });
            if (code >= 200 && code < 300) return { ok: true, photo: null };
            // An expired or removed link answers 404 like an unknown one
            const message = code === 404 ? ERRORS.noPermission : uploadErrorMessage(code, body, ERRORS);
            return { ok: false, status: code, message };
        },
        onChange: () => scheduleRender(),
        onIdle: () => scheduleRender(),
    });

    function scheduleRender() {
        if (!frame) frame = requestAnimationFrame(render);
    }

    function render() {
        frame = 0;
        const total = items.length;
        const added = items.filter((item) => item.phase === 'uploaded').length;
        const failed = items.filter((item) => item.phase === 'failed');
        const finished = queue.idle;
        const totalBytes = items.reduce((sum, item) => sum + item.file.size, 0) || 1;
        const loaded = items.reduce(
            (sum, item) => sum + (item.phase === 'uploaded' ? item.file.size : item.loaded ?? 0), 0);

        part('title').textContent = finished
            ? `${plural(added, 'photo')} added`
            : `Adding ${plural(total, 'photo')}… ${added} done`;
        const detail = part('detail');
        detail.hidden = failed.length === 0;
        if (failed.length > 0) {
            detail.textContent = `${failed.length} couldn't be added: ${failed[0].error}`;
        }
        progress.value = finished ? 1 : loaded / totalBytes;
        progress.hidden = finished;
        cancelButton.hidden = finished;
        doneButton.hidden = !finished;
        input.disabled = !finished;
    }

    input.addEventListener('change', () => {
        const files = [...(input.files ?? [])];
        input.value = '';
        if (files.length === 0) return;

        items = files.map((file) => ({ file, phase: 'queued', loaded: 0, error: null }));
        status.hidden = false;
        for (const item of items) {
            if (!isMedia(item.file)) {
                item.phase = 'failed';
                item.error = 'Only photos and videos can be added';
            } else if (item.file.size > maxSize) {
                item.phase = 'failed';
                item.error = ERRORS.tooLarge;
            } else {
                queue.push(item);
            }
        }
        render();
    });

    cancelButton.addEventListener('click', () => queue.cancel());
    doneButton.addEventListener('click', () => {
        status.hidden = true;
        if (items.some((item) => item.phase === 'uploaded')) location.reload();
    });
});
