import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { APIRequestContext, Page } from '@playwright/test';
import { expect, gotoReady, loginAs, test, type UserId } from '../fixtures/auth';
import { folderId, getSeed, photo, type SeedPhoto } from '../harness/seed';
import { formatDate } from '../../assets/js/core/format.js';
import { EXTEND_THRESHOLD, WINDOW_AFTER, WINDOW_BEFORE } from '../../assets/js/viewer/source.js';

/** alice's or bob's timeline (filter all), in order */
function timeline(user: UserId): SeedPhoto[] {
    const holiday = folderId('Holiday');
    return Object.values(getSeed().photos)
        .filter((p) => !p.trashed
            && (p.userId === user || p.userId === null || (user === 'bob' && p.folderId === holiday)))
        .sort((a, b) => b.createdAt - a.createdAt || b.id - a.id);
}

const viewer = (page: Page) => page.getByTestId('viewer');
const tile = (page: Page, id: number) => page.locator(`[data-testid="photo-tile"][data-photo-id="${id}"]`);
const photoUrl = (id: number) => new RegExp(`[?&]photo=${id}(&|$)`);

async function gotoGrid(page: Page, url = '/') {
    await gotoReady(page, url);
    await expect(page.getByTestId('photo-grid')).toHaveAttribute('data-ready', '');
}

/** Opens a deep link and waits until the viewer shows the photo */
async function gotoViewer(page: Page, url: string, id: number) {
    await gotoReady(page, url);
    await expectShowing(page, id);
}

async function expectShowing(page: Page, id: number) {
    await expect(viewer(page)).toBeVisible();
    await expect(viewer(page)).toHaveAttribute('data-photo-id', String(id));
}

async function expectPhoto(page: Page, expected: SeedPhoto) {
    await expectShowing(page, expected.id);
    await expect(page.getByTestId('viewer-title')).toHaveText(formatDate(expected.createdAt, 'viewer'));
    await expect(page).toHaveURL(photoUrl(expected.id));
}

/** The photos of one of the seed folders, in order */
function folderPhotos(name: string): SeedPhoto[] {
    return Object.values(getSeed().photos)
        .filter((p) => !p.trashed && p.folderId === folderId(name))
        .sort((a, b) => b.createdAt - a.createdAt || b.id - a.id);
}

/** Uploads fixture files as judy with the given creation times, returns their ids in order */
async function uploadAsCarol(
    request: APIRequestContext,
    files: { fixture: string, name: string, time: number }[],
    folder?: number,
) {
    const ids = [];
    for (const { fixture, name, time } of files) {
        // The server reuses a photo with the same content, so make each upload unique
        const buffer = Buffer.concat([
            readFileSync(join(__dirname, '../fixtures/photos', fixture)),
            Buffer.from(`${name} ${Date.now()}`),
        ]);
        const target = folder === undefined ? '' : `&folder_id=${folder}`;
        const response = await request.post(`/api/upload?time_created=${time}${target}`, {
            multipart: { file: { name, mimeType: 'image/jpeg', buffer } },
        });
        expect(response.ok(), await response.text()).toBe(true);
        ids.push((await response.json()).id as number);
    }
    return ids;
}

test.describe('opening and closing', () => {
    test('a tile click opens the photo, Back closes it, a reload opens it directly', async ({ alicePage: page }) => {
        const [first] = timeline('alice');
        await gotoGrid(page);

        await tile(page, first.id).click();
        await expectPhoto(page, first);
        await expect(viewer(page)).toHaveAttribute('role', 'dialog');
        await expect(viewer(page)).toHaveAttribute('aria-modal', 'true');

        await page.goBack();
        await expect(viewer(page)).toBeHidden();
        await expect(page).toHaveURL(/\/$/);
        await expect(tile(page, first.id)).toBeFocused();

        await gotoViewer(page, `/?photo=${first.id}`, first.id);
        await expect(page.getByTestId('viewer-title')).toHaveText(formatDate(first.createdAt, 'viewer'));
        // Opened by the URL: closing replaces it
        await page.getByTestId('viewer-close').click();
        await expect(viewer(page)).toBeHidden();
        await expect(page).toHaveURL(/\/$/);
    });

    test('Escape closes and focus returns to the tile', async ({ alicePage: page, isMobile }) => {
        test.skip(isMobile, 'Keyboard');
        const photos = timeline('alice');
        await gotoGrid(page);
        await tile(page, photos[2].id).focus();
        await page.keyboard.press('Enter');
        await expectPhoto(page, photos[2]);
        await expect(viewer(page)).toBeFocused();

        // The page underneath is inert, and the grid doesn't zoom under the viewer
        await expect(page.getByTestId('nav-rail')).toHaveAttribute('inert', '');
        const zoom = await page.getByTestId('photo-grid').getAttribute('data-zoom');
        await page.keyboard.press('Equal');
        await expect(page.getByTestId('photo-grid')).toHaveAttribute('data-zoom', zoom!);

        await page.keyboard.press('Escape');
        await expect(viewer(page)).toBeHidden();
        await expect(page).toHaveURL(/\/$/);
        await expect(tile(page, photos[2].id)).toBeFocused();
        await expect(page.getByTestId('nav-rail')).not.toHaveAttribute('inert', '');
    });

    test('a memory opens in its own context, kept in the URL', async ({ alicePage: page }) => {
        const memory = photo('public/memory-2y.jpg');
        await gotoGrid(page);
        await page.getByTestId('memory-card').first().click();
        await expectShowing(page, memory.id);
        await expect(page).toHaveURL(/ctx=memories%3A2/);
        // A single photo: no neighbours
        await expect(page.getByTestId('viewer-next')).toBeHidden();
        await expect(page.getByTestId('viewer-prev')).toBeHidden();
    });
});

test.describe('navigation', () => {
    test('keys and buttons walk across a month boundary', async ({ alicePage: page, isMobile }) => {
        test.skip(isMobile, 'Keyboard and arrow buttons');
        const photos = timeline('alice');
        const month = (p: SeedPhoto) => new Date(p.createdAt * 1000).toISOString().slice(0, 7);
        const last = photos.findIndex((p, i) => month(p) !== month(photos[i + 1]));
        await gotoGrid(page);

        await tile(page, photos[0].id).click();
        await expectPhoto(page, photos[0]);
        await expect(page.getByTestId('viewer-prev')).toBeHidden();

        for (let i = 1; i <= last + 1; i++) {
            await page.keyboard.press('ArrowRight');
            await expectPhoto(page, photos[i]);
        }
        expect(month(photos[last + 1])).not.toBe(month(photos[last]));
        await page.keyboard.press('ArrowLeft');
        await expectPhoto(page, photos[last]);

        await page.getByTestId('viewer-next').click();
        await expectPhoto(page, photos[last + 1]);
        await page.getByTestId('viewer-prev').click();
        await expectPhoto(page, photos[last]);

        // Back still closes: navigating replaces the URL
        await page.goBack();
        await expect(viewer(page)).toBeHidden();
        await expect(page).toHaveURL(/\/$/);
    });

    test('a folder tile walks only the folder, Back restores the folder page', async ({ alicePage: page, isMobile }) => {
        test.skip(isMobile, 'Keyboard');
        const folder = folderId('Holiday');
        const photos = folderPhotos('Holiday');
        expect(photos.length).toBeGreaterThan(2);
        const contexts = new Set<string | null>();
        page.on('request', (request) => {
            const url = new URL(request.url());
            if (url.pathname === '/api/context/neighbors') contexts.add(url.searchParams.get('ctx'));
        });
        await gotoGrid(page, `/folders/${folder}`);

        await tile(page, photos[0].id).click();
        await expectPhoto(page, photos[0]);
        await expect(page).not.toHaveURL(/ctx=/);
        await expect(page.getByTestId('viewer-prev')).toBeHidden();
        for (const expected of photos.slice(1)) {
            await page.keyboard.press('ArrowRight');
            await expectPhoto(page, expected);
        }
        await expect(page.getByTestId('viewer-next')).toBeHidden();
        await page.keyboard.press('ArrowRight');
        await expectShowing(page, photos.at(-1)!.id);
        expect([...contexts]).toEqual([`folder:${folder}`]);

        await page.goBack();
        await expect(viewer(page)).toBeHidden();
        await expect(page).toHaveURL(new RegExp(`/folders/${folder}$`));
        await expect(tile(page, photos.at(-1)!.id)).toBeFocused();
    });

    test('Escape closes the menu, then the info sheet, then the viewer', async ({ alicePage: page, isMobile }) => {
        test.skip(isMobile, 'Keyboard');
        // Narrow: the info panel is a bottom sheet
        await page.setViewportSize({ width: 800, height: 720 });
        const photos = timeline('alice');
        await gotoViewer(page, `/?photo=${photos[0].id}`, photos[0].id);
        const panel = page.getByTestId('viewer-info-panel');
        const menu = page.getByTestId('viewer-more');
        await page.keyboard.press('i');
        await expect(panel).toBeVisible();
        await menu.locator('summary').click();
        await expect(menu).toHaveAttribute('open', '');

        // The arrows don't navigate under the open menu
        await page.keyboard.press('ArrowRight');
        await expectShowing(page, photos[0].id);

        await page.keyboard.press('Escape');
        await expect(menu).not.toHaveAttribute('open', '');
        await expect(panel).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(panel).toBeHidden();
        await expect(viewer(page)).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(viewer(page)).toBeHidden();
    });

    test('walks beyond the loaded window to the end of the context', async ({ alicePage: page, isMobile }) => {
        test.skip(isMobile, 'Keyboard');
        const photos = timeline('alice');
        // Far enough from the end that the first window doesn't reach it
        const start = photos.length - (WINDOW_AFTER + EXTEND_THRESHOLD + 6);
        expect(start).toBeGreaterThan(WINDOW_BEFORE);
        await gotoViewer(page, `/?photo=${photos[start].id}`, photos[start].id);

        const extended = page.waitForRequest(/\/api\/context\/neighbors\?.*start=/);
        for (let i = start + 1; i < photos.length; i++) {
            await page.keyboard.press('ArrowRight');
            await expectShowing(page, photos[i].id);
        }
        await extended;
        await expectPhoto(page, photos.at(-1)!);
        await expect(page.getByTestId('viewer-next')).toBeHidden();
        await page.keyboard.press('ArrowRight');
        await expectShowing(page, photos.at(-1)!.id);
    });

    test('a flick at release navigates after a short, slow drag; a pause before lifting does not', async ({ alicePage: page, isMobile }) => {
        test.skip(!isMobile, 'Touch');
        const photos = timeline('alice');
        await gotoViewer(page, `/?photo=${photos[0].id}`, photos[0].id);
        const cdp = await page.context().newCDPSession(page);
        const { width, height } = page.viewportSize()!;
        const y = height / 2;
        let now = Date.now() / 1000;
        const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', x: number | undefined, afterMs: number) => {
            now += afterMs / 1000;
            return cdp.send('Input.dispatchTouchEvent', {
                type, timestamp: now, touchPoints: x === undefined ? [] : [{ x, y, id: 1 }],
            });
        };
        // 18% of the width: under the distance threshold, and slower than the flick speed on average
        const drag = async (releaseAfterMs: number) => {
            await touch('touchStart', width * 0.7, 0);
            await touch('touchMove', width * 0.65, 500);
            await touch('touchMove', width * 0.6, 500);
            // 12% in the last 40 ms
            await touch('touchMove', width * 0.58, 20);
            await touch('touchMove', width * 0.52, 20);
            await touch('touchEnd', undefined, releaseAfterMs);
        };

        await drag(500);
        await expectPhoto(page, photos[0]);

        await drag(5);
        await expectPhoto(page, photos[1]);
    });

    test('swipe left shows the next photo, swipe down closes', async ({ alicePage: page, isMobile }) => {
        test.skip(!isMobile, 'Touch');
        const photos = timeline('alice');
        await gotoViewer(page, `/?photo=${photos[0].id}`, photos[0].id);
        const cdp = await page.context().newCDPSession(page);
        const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd' | 'touchCancel', x?: number, y?: number) => cdp.send('Input.dispatchTouchEvent', {
            type, touchPoints: x === undefined ? [] : [{ x, y: y!, id: 1 }],
        });
        const { width, height } = page.viewportSize()!;

        await touch('touchStart', width * 0.8, height / 2);
        for (let step = 1; step <= 6; step++) await touch('touchMove', width * (0.8 - step * 0.1), height / 2);
        await touch('touchEnd');
        await expectPhoto(page, photos[1]);

        await touch('touchStart', width / 2, height * 0.3);
        for (let step = 1; step <= 6; step++) await touch('touchMove', width / 2, height * 0.3 + step * 40);
        await touch('touchEnd');
        await expect(viewer(page)).toBeHidden();
        await expect(page).toHaveURL(/\/$/);
    });
});

test.describe('actions', () => {
    test.describe.configure({ mode: 'serial' });

    test('favourite toggles the heart and persists', async ({ page, isMobile }) => {
        test.skip(isMobile, 'Mutates judy\'s photos');
        await loginAs(page, 'judy');
        const [id] = await uploadAsCarol(page.request, [
            { fixture: 'public/kite.jpg', name: 'judy-favorite.jpg', time: Date.UTC(2031, 0, 1) / 1000 },
        ]);
        await gotoViewer(page, `/?photo=${id}`, id);
        const star = page.getByTestId('viewer-favorite');
        await expect(star).toHaveAttribute('aria-pressed', 'false');

        const favorited = page.waitForResponse((r) => r.url().endsWith(`/api/favorite/${id}`) && r.request().method() === 'POST');
        await star.click();
        expect((await favorited).ok()).toBe(true);
        await expect(star).toHaveAttribute('aria-pressed', 'true');
        await expect(star).toHaveAccessibleName('Remove from favorites');

        await page.reload();
        await expectShowing(page, id);
        await expect(star).toHaveAttribute('aria-pressed', 'true');

        await page.keyboard.press('f');
        await expect(star).toHaveAttribute('aria-pressed', 'false');
        await page.reload();
        await expectShowing(page, id);
        await expect(star).toHaveAttribute('aria-pressed', 'false');
    });

    test('trash moves to the next photo and removes the tile, Undo restores it', async ({ page, isMobile }) => {
        test.skip(isMobile, 'Mutates judy\'s photos');
        await loginAs(page, 'judy');
        const base = Date.UTC(2032, 0, 10) / 1000;
        const [a, b, c] = await uploadAsCarol(page.request, [
            { fixture: 'public/garden.jpg', name: 'judy-a.jpg', time: base },
            { fixture: 'public/picnic.jpg', name: 'judy-b.jpg', time: base - 86400 },
            { fixture: 'public/bikes.jpg', name: 'judy-c.jpg', time: base - 2 * 86400 },
        ]);
        await gotoGrid(page);
        await tile(page, b).click();
        await expectShowing(page, b);

        await page.getByTestId('viewer-delete').click();
        const dialog = page.getByTestId('delete-dialog');
        await expect(dialog).toBeVisible();
        await expect(dialog.getByRole('heading')).toHaveText('Delete photo');
        await expect(dialog.locator('img')).toHaveCount(1);
        await dialog.getByTestId('delete-confirm').click();
        await expect(dialog).toBeHidden();

        const toast = page.getByTestId('toast').filter({ hasText: 'Photo moved to trash' });
        await expect(toast).toBeVisible();
        await expectShowing(page, c);
        await expect(tile(page, b)).toHaveCount(0);
        await expect(tile(page, a)).toHaveCount(1);

        const restored = page.waitForResponse((r) => r.url().endsWith('/api/trash/restore'));
        // After the restore, the viewer reloads its window around the current photo
        const reloaded = page.waitForResponse((r) => r.url().includes('/api/context/neighbors')
            && new URL(r.url()).searchParams.get('photo_id') === String(c));
        await toast.getByRole('button', { name: 'Undo' }).click();
        expect((await restored).ok()).toBe(true);
        expect((await reloaded).ok()).toBe(true);
        const info = await (await page.request.get(`/api/photos/${b}/info`)).json();
        expect(info.photo.trashed_on).toBeNull();
        // Back in the grid and in the viewer's context
        await expect(tile(page, b)).toHaveCount(1);
        await page.keyboard.press('ArrowLeft');
        await expectShowing(page, b);
    });

    test('Change date moves the photo in the viewer and the grid', async ({ page, isMobile }) => {
        test.skip(isMobile, 'Mutates judy\'s photos');
        await loginAs(page, 'judy');
        const [a, b] = await uploadAsCarol(page.request, [
            { fixture: 'public/garden.jpg', name: 'judy-date-a.jpg', time: Date.UTC(2019, 0, 20, 10, 15) / 1000 },
            { fixture: 'public/picnic.jpg', name: 'judy-date-b.jpg', time: Date.UTC(2019, 0, 10) / 1000 },
        ]);
        await gotoGrid(page);
        await gotoViewer(page, `/?photo=${a}`, a);
        await page.getByTestId('viewer-info').click();
        const panel = page.getByTestId('viewer-info-panel');
        await panel.getByTestId('viewer-info-change-date').click();

        const dialog = page.getByTestId('change-date-dialog');
        const input = dialog.getByTestId('change-date-input');
        // The server's time zone: Bucharest is UTC+2 in winter
        await expect(input).toHaveValue('2019-01-20T12:15');

        // The server's range check is shown in the dialog
        await input.fill('1800-01-01T00:00');
        await dialog.getByTestId('change-date-save').click();
        await expect(dialog.getByTestId('change-date-error')).toHaveText('The date is out of range');

        const moved = Date.UTC(2018, 11, 5, 6, 30) / 1000;
        await input.fill('2018-12-05T08:30');
        await dialog.getByTestId('change-date-save').click();
        await expect(dialog).toBeHidden();
        await expect(page.getByTestId('toast').filter({ hasText: 'Date changed' })).toBeVisible();

        await expect(page.getByTestId('viewer-title')).toHaveText(formatDate(moved, 'viewer'));
        await expect(panel.getByTestId('viewer-info-date')).toHaveText(formatDate(moved, 'long'));
        // Now older than b, so b comes before it
        await expect(page.getByTestId('viewer-prev')).toBeVisible();
        await page.keyboard.press('ArrowLeft');
        await expectShowing(page, b);
        // The grid has a section for the month that wasn't on the page
        await expect(page.locator('[data-testid="month-section"][data-month="2018-12"]')).toHaveAttribute('data-count', '1');
    });

    test('the trash context offers Restore and Delete forever', async ({ alicePage: page }) => {
        const trashed = photo('alice/alice-f.jpg');
        await gotoViewer(page, `/trash?photo=${trashed.id}&ctx=trash`, trashed.id);
        await expect(page.getByTestId('viewer-restore')).toBeVisible();
        await expect(page.getByTestId('viewer-delete-forever')).toBeVisible();
        await expect(page.getByTestId('viewer-info')).toBeVisible();
        for (const hidden of ['viewer-delete', 'viewer-share', 'viewer-move', 'viewer-favorite']) {
            await expect(page.getByTestId(hidden)).toBeHidden();
        }

        await page.getByTestId('viewer-delete-forever').click();
        const dialog = page.getByTestId('delete-dialog');
        await expect(dialog.getByRole('heading')).toHaveText('Delete permanently');
        await expect(dialog).toContainText('cannot be recovered');
        await dialog.getByTestId('delete-cancel').click();
        await expect(dialog).toBeHidden();
        await expectShowing(page, trashed.id);
    });

    test('Share is hidden when the browser can\'t share files', async ({ alicePage: page }) => {
        await page.addInitScript(() => { (navigator as any).canShare = () => false; });
        const [first] = timeline('alice');
        await gotoViewer(page, `/?photo=${first.id}`, first.id);
        await expect(page.getByTestId('viewer-delete')).toBeVisible();
        await expect(page.getByTestId('viewer-share')).toBeHidden();
    });

    test('Share downloads the file, then opens the share sheet', async ({ alicePage: page }) => {
        await page.addInitScript(() => {
            (navigator as any).canShare = () => true;
            (navigator as any).share = async (data: { files: File[] }) => {
                const error = (window as any).shareError;
                (window as any).shareError = null;
                if (error) throw new DOMException('Share failed', error);
                (window as any).shared = data.files.map((file) => file.name);
            };
        });
        const [first] = timeline('alice');
        await gotoViewer(page, `/?photo=${first.id}`, first.id);
        const share = page.getByTestId('viewer-share');
        const toast = (text: string) => page.getByTestId('toast').filter({ hasText: text });

        let release = () => {};
        await page.route('**/api/download/**', async (route) => {
            await new Promise<void>((resolve) => { release = resolve; });
            await route.continue();
        });
        await share.click();
        await expect(share).toHaveAttribute('aria-busy', 'true');
        await expect(share.locator('.loading-spinner')).toBeVisible();
        release();
        await expect.poll(() => page.evaluate(() => (window as any).shared)).toEqual([first.name]);
        await expect(share).not.toHaveAttribute('aria-busy');
        await page.unroute('**/api/download/**');

        // The tap's activation expired during the download: a second tap shares the same file
        await page.evaluate(() => { (window as any).shared = null; (window as any).shareError = 'NotAllowedError'; });
        let downloads = 0;
        page.on('request', (request) => { if (request.url().includes('/api/download/')) downloads++; });
        await share.click();
        await toast('Ready to share').getByRole('button', { name: 'Share' }).click();
        await expect.poll(() => page.evaluate(() => (window as any).shared)).toEqual([first.name]);
        expect(downloads).toBe(1);

        await page.evaluate(() => { (window as any).shareError = 'DataError'; });
        await share.click();
        await expect(toast('Couldn\'t share the photo')).toBeVisible();
    });
});

test.describe('info panel', () => {
    test('shows the name, resolution and folder, and follows the navigation', async ({ alicePage: page }) => {
        const trip = folderPhotos('Family Trip');
        // A plain deep link: the folder page names its own context
        await gotoViewer(page, `/folders/${folderId('Family Trip')}?photo=${trip[0].id}`, trip[0].id);

        await page.getByTestId('viewer-info').click();
        const panel = page.getByTestId('viewer-info-panel');
        await expect(panel).toBeVisible();
        for (const [index, expected] of [[0, trip[0]], [1, trip[1]]] as const) {
            const { details } = await (await page.request.get(`/api/photos/${expected.id}/info`)).json();
            await expect(panel.getByTestId('viewer-info-name')).toHaveText(expected.name);
            await expect(panel.getByTestId('viewer-info-date')).toHaveText(formatDate(expected.createdAt, 'long'));
            await expect(panel.getByTestId('viewer-info-type')).toContainText('Image (JPG)');
            await expect(panel.getByTestId('viewer-info-type')).toContainText(`${details.width} × ${details.height}`);
            await expect(panel.getByTestId('viewer-info-folder').getByRole('link', { name: 'Family Trip' }))
                .toHaveAttribute('href', `/folders/${folderId('Family Trip')}`);
            await expect(panel.getByTestId('viewer-info-visibility')).toContainText('Family');
            if (index === 0) {
                // Navigating keeps the panel open on the new photo
                await page.keyboard.press('ArrowRight');
                await expectShowing(page, trip[1].id);
            }
        }

        await page.getByTestId('viewer-info-close').click();
        await expect(panel).toBeHidden();
    });
});

test.describe('video', () => {
    test('plays, and the ±5 s buttons seek', async ({ bobPage: page }) => {
        const video = photo('bob/VID_20240610_120000.mp4');
        await gotoViewer(page, `/?photo=${video.id}`, video.id);
        const element = page.getByTestId('viewer-video');
        await expect(element).toHaveAttribute('src', `/api/download/${video.id}?inline=1`);
        const time = () => element.evaluate((v: HTMLVideoElement) => v.currentTime);

        await page.getByTestId('video-play').click();
        await expect.poll(time).toBeGreaterThan(0);
        await page.getByTestId('video-play').click();
        await expect.poll(() => element.evaluate((v: HTMLVideoElement) => v.paused)).toBe(true);
        await expect(page.getByTestId('video-time')).toHaveText(/^00:0\d \/ 00:02$/);

        await page.getByTestId('video-forward').click();
        await expect.poll(time).toBeCloseTo(2, 0);
        await page.getByTestId('video-back').click();
        await expect.poll(time).toBe(0);

        await page.getByTestId('video-mute').click();
        await expect.poll(() => element.evaluate((v: HTMLVideoElement) => v.muted)).toBe(true);
    });
});
