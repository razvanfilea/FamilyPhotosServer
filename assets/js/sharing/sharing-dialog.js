// The sharing dialog (templates/sharing/dialog.html). Every change is an HTMX request that gets the
// dialog back from the server; this only handles what happens in the browser before one is made: the
// member menus, the add panels, the expiry choices and custom dates, the delete confirmation, and copying
// or sharing links.

import { register } from '../core/registry.js';
import { setIcon } from '../core/dom.js';
import { toast } from '../core/toast.js';

/** Keeps the folder page's badge in line: "Shared (2)" / "Personal" for the user's own folders */
function updateBadge(memberCount) {
    const label = document.querySelector('[data-bind="folder-badge-label"]');
    const icon = document.querySelector('[data-bind="folder-badge-icon"]');
    if (!label || !icon) return;
    label.textContent = memberCount > 0 ? `Shared (${memberCount})` : 'Personal';
    setIcon(icon, memberCount > 0 ? 'group' : 'person');
}

register('sharing-dialog', (root) => {
    if (root.dataset.canModify === 'true') {
        updateBadge(Number(root.dataset.memberCount));
    }

    const origin = root.querySelector('[data-role="origin"]');
    if (origin) origin.value = location.origin;

    const linkUrl = (link) => new URL(link.dataset.path, location.origin).href;
    for (const link of root.querySelectorAll('[data-testid="sharing-link"]')) {
        link.dataset.url = linkUrl(link);
    }

    async function copyLink(link) {
        try {
            await navigator.clipboard.writeText(linkUrl(link));
            toast('Link copied', { type: 'success' });
        } catch {
            toast("Couldn't copy the link", { type: 'error' });
        }
    }

    /** The system share sheet where there is one, else the clipboard */
    async function shareLink(link) {
        if (!navigator.share) {
            await copyLink(link);
            return;
        }
        try {
            await navigator.share({ url: linkUrl(link) });
        } catch (error) {
            if (!(error instanceof DOMException && error.name === 'AbortError')) await copyLink(link);
        }
    }

    function closeMenus(except) {
        for (const menu of root.querySelectorAll('[data-role="menu"]:not([hidden])')) {
            if (menu === except) continue;
            menu.hidden = true;
            menu.parentElement.querySelector('[data-action="toggle-menu"]').setAttribute('aria-expanded', 'false');
        }
    }

    root.addEventListener('click', (event) => {
        const button = /** @type {Element} */ (event.target).closest('[data-action]');
        if (!button || !root.contains(button)) {
            if (!(/** @type {Element} */ (event.target).closest('[data-role="menu"]'))) closeMenus();
            return;
        }
        const link = button.closest('[data-testid="sharing-link"]');

        switch (button.dataset.action) {
            case 'toggle-menu': {
                const menu = button.parentElement.querySelector('[data-role="menu"]');
                closeMenus(menu);
                menu.hidden = !menu.hidden;
                button.setAttribute('aria-expanded', String(!menu.hidden));
                if (!menu.hidden) menu.querySelector('button[aria-checked="true"]')?.focus();
                break;
            }
            case 'close-panel':
                button.closest('details').open = false;
                break;
            case 'copy-link':
                copyLink(link);
                break;
            case 'share-link':
                shareLink(link);
                break;
            case 'close-qr':
                link.querySelector('[data-role="qr"]').replaceChildren();
                break;
            case 'delete-link':
                link.querySelector('[data-role="confirm-delete"]').hidden = false;
                link.querySelector('[data-testid="sharing-link-remove-confirm"]').focus();
                break;
            case 'cancel-delete':
                link.querySelector('[data-role="confirm-delete"]').hidden = true;
                break;
        }
    });

    root.addEventListener('keydown', (event) => {
        const menu = /** @type {Element} */ (event.target).closest('[data-role="menu"]');
        if (event.key !== 'Escape' || !menu) return;
        // Closes the menu, not the dialog
        event.preventDefault();
        event.stopPropagation();
        closeMenus();
        /** @type {HTMLElement} */ (menu.parentElement.querySelector('[data-action="toggle-menu"]')).focus();
    });

    // One add panel open at a time
    for (const panel of root.querySelectorAll('details.fp-sharing__add')) {
        panel.addEventListener('toggle', () => {
            if (!panel.open) return;
            for (const other of root.querySelectorAll('details.fp-sharing__add[open]')) {
                if (other !== panel) other.open = false;
            }
        });
    }

    /** The date input follows "Custom date…"; a disabled one isn't sent */
    function showCustomDate(select) {
        const date = /** @type {HTMLInputElement} */ (select.parentElement.querySelector('[data-role="expiry-date"]'));
        const custom = select.value === 'custom';
        date.hidden = !custom;
        date.disabled = !custom;
        if (custom && !date.value) date.value = date.min;
    }

    root.addEventListener('change', (event) => {
        const select = /** @type {Element} */ (event.target).closest('[data-role="expiry"]');
        if (select) showCustomDate(select);
    });

    // A link that can add photos must expire within 90 days: longer choices are disabled, like the app
    const linkForm = /** @type {HTMLFormElement|null} */ (root.querySelector('[data-role="link-form"]'));
    linkForm?.querySelector('[data-role="can-upload"]').addEventListener('change', (event) => {
        const upload = /** @type {HTMLInputElement} */ (event.target).checked;
        const select = /** @type {HTMLSelectElement} */ (linkForm.querySelector('[data-role="expiry"]'));
        const date = /** @type {HTMLInputElement} */ (linkForm.querySelector('[data-role="expiry-date"]'));
        for (const option of select.options) {
            option.disabled = upload && option.dataset.allowsUpload !== 'true';
        }
        if (upload) date.max = linkForm.dataset.maxUploadDate;
        else date.removeAttribute('max');
        // ISO dates compare as strings
        const lateDate = select.value === 'custom' && date.value > date.max;
        if (select.selectedOptions[0]?.disabled || (upload && lateDate)) {
            select.value = '7';
            showCustomDate(select);
        }
    });
});
