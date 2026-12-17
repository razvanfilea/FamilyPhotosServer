// Where the photos of a context are served from: the guests of a link share only reach the link's own
// routes. The same rule is `PhotoListContext::media_base` on the server.

const LINK_PREFIX = 'link:';

/** Whether a context is a link share's, which its guests only view (no favorites or changes) */
export const isLinkContext = (/** @type {string|null|undefined} */ contextKey) =>
    contextKey?.startsWith(LINK_PREFIX) ?? false;

/** The base of `/preview/{id}`, `/screen/{id}` and `/download/{id}` for a context's photos */
export function mediaBase(/** @type {string|null|undefined} */ contextKey) {
    return isLinkContext(contextKey) ? `/api/s/${contextKey.slice(LINK_PREFIX.length)}` : '/api';
}

/** The info panel of a context's photo */
export function infoUrl(/** @type {string|null|undefined} */ contextKey, /** @type {number} */ photoId) {
    return isLinkContext(contextKey)
        ? `/s/${contextKey.slice(LINK_PREFIX.length)}/info/${photoId}`
        : `/ui/viewer/info/${photoId}`;
}
