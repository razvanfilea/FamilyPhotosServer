import type { Page } from '@playwright/test';
import { expect, gotoReady } from '../fixtures/auth';
import { test } from '../fixtures/folders';
import { folderId, getSeed } from '../harness/seed';

// Seeded folders: alice's "Holiday" (8 photos, shared with bob, newest photo 2024-07) and
// "Private" (3, 2024-01), and the public "Family Trip" (5, 2023-07).

const cards = (page: Page) => page.getByTestId('folder-card');
const card = (page: Page, name: string) => cards(page).filter({ has: page.getByTestId('folder-card-name').getByText(name, { exact: true }) });

test.describe('folders tab', () => {
    test('lists the folders with counts and types', async ({ alicePage: page }) => {
        await gotoReady(page, '/folders');
        await expect(page.getByRole('heading', { level: 1 })).toHaveText('Folders');

        const holiday = card(page, 'Holiday');
        await expect(holiday).toHaveAttribute('data-type', 'personal');
        await expect(holiday.getByTestId('folder-card-meta')).toHaveText('8 photos');
        await expect(holiday).toHaveAttribute('href', `/folders/${folderId('Holiday')}`);
        await expect(card(page, 'Private').getByTestId('folder-card-meta')).toHaveText('3 photos');
        await expect(card(page, 'Family Trip')).toHaveAttribute('data-type', 'family');
        await expect(card(page, 'Family Trip').getByTestId('folder-card-meta')).toHaveText('5 photos');
        await expect(holiday.locator('img')).toHaveAttribute('src', /^\/api\/preview\/\d+$/);
    });

    test('filter chips narrow the list and are remembered', async ({ alicePage: page }) => {
        await gotoReady(page, '/folders');

        await page.getByTestId('filter-chip-personal').click();
        await expect(card(page, 'Family Trip')).toHaveCount(0);
        await expect(card(page, 'Holiday')).toBeVisible();
        await expect(card(page, 'Private')).toBeVisible();

        await page.getByTestId('filter-chip-family').click();
        await expect(card(page, 'Holiday')).toHaveCount(0);
        await expect(card(page, 'Family Trip')).toBeVisible();

        await page.getByTestId('filter-chip-shared').click();
        await expect(page.getByTestId('folder-list').getByTestId('empty-state')).toContainText('No shared folders');
        await expect(page.getByTestId('new-folder')).toBeVisible();

        await page.getByTestId('filter-chip-family').click();
        await expect(card(page, 'Family Trip')).toBeVisible();
        await page.reload();
        await expect(page.getByTestId('filter-chip-family')).toHaveAttribute('aria-pressed', 'true');
        await expect(card(page, 'Holiday')).toHaveCount(0);
    });

    test('grid and list views, remembered', async ({ alicePage: page }) => {
        await gotoReady(page, '/folders');
        const list = page.getByTestId('folder-list');
        await expect(list).toHaveAttribute('data-view', 'grid');
        await expect(card(page, 'Holiday').getByTestId('folder-card-meta')).toHaveText('8 photos');

        await page.getByTestId('folder-view-toggle').click();
        await expect(list).toHaveAttribute('data-view', 'list');
        await expect(card(page, 'Holiday').getByTestId('folder-card-meta')).toHaveText('8 photos • Personal');
        await expect(card(page, 'Family Trip').getByTestId('folder-card-meta')).toHaveText('5 photos • Family');

        await page.reload();
        await expect(page.getByTestId('folder-list')).toHaveAttribute('data-view', 'list');
        await page.getByTestId('folder-view-toggle').click();
        await expect(page.getByTestId('folder-list')).toHaveAttribute('data-view', 'grid');
    });

});

test.describe('folder management', () => {
    test('create a folder and land on its empty page', async ({ alicePage: page, folders }) => {
        const name = folders.name('Created');
        await gotoReady(page, '/folders');
        await page.getByTestId('new-folder').click();

        const dialog = page.getByTestId('folder-name-dialog');
        await expect(dialog).toBeVisible();
        const confirm = page.getByTestId('folder-name-confirm');
        await expect(confirm).toBeDisabled();
        await page.getByTestId('folder-name-input').fill('   ');
        await expect(confirm).toBeDisabled();
        await page.getByTestId('folder-name-input').fill(name);
        await expect(confirm).toBeEnabled();
        await confirm.click();

        await expect(page).toHaveURL(/\/folders\/\d+$/);
        await expect(page.getByTestId('folder-title')).toHaveText(name);
        await expect(page.getByTestId('folder-page').getByTestId('empty-state')).toContainText('This folder is empty');
        await expect(page.getByTestId('folder-count')).toHaveText('0 photos');
        await expect(page.getByTestId('folder-badge')).toContainText('Personal');
        // Remove it again after the test
        const id = Number(new URL(page.url()).pathname.split('/').pop());
        const owner = await folders.as('alice');
        await owner.delete(`/api/folders/${id}`);
    });

    test('an existing name opens that folder instead of failing', async ({ alicePage: page, folders }) => {
        const name = folders.name('Twice');
        const id = await folders.create('alice', name);
        await gotoReady(page, '/folders');
        await page.getByTestId('new-folder').click();
        await page.getByTestId('folder-name-input').fill(name);
        await page.getByTestId('folder-name-confirm').click();
        await expect(page).toHaveURL(new RegExp(`/folders/${id}$`));
    });

    test('rename and change the visibility', async ({ alicePage: page, folders }) => {
        const id = await folders.create('alice', folders.name('Before'));
        const newName = folders.name('After');
        await gotoReady(page, `/folders/${id}`);

        await page.getByTestId('folder-edit').click();
        const input = page.getByTestId('folder-name-input');
        await expect(input).toHaveValue(folders.name('Before'));
        await expect(page.getByTestId('folder-visibility-warning')).toBeHidden();

        await input.fill(newName);
        await page.getByTestId('folder-visibility-family').check();
        await expect(page.getByTestId('folder-visibility-warning')).toHaveText('All photos in this folder will become visible to the whole family.');
        await page.getByTestId('folder-visibility-personal').check();
        await expect(page.getByTestId('folder-visibility-warning')).toBeHidden();
        await page.getByTestId('folder-visibility-family').check();
        await page.getByTestId('folder-name-confirm').click();

        await expect(page.getByTestId('toast')).toHaveText(/Folder renamed/);
        await expect(page.getByTestId('folder-title')).toHaveText(newName);
        await expect(page).toHaveTitle(`${newName} - Family Photos`);
        await expect(page.getByTestId('folder-badge')).toContainText('Family');
        // Public folders are only shared through links
        await expect(page.getByTestId('folder-share')).toBeVisible();

        await page.getByTestId('folder-edit').click();
        await page.getByTestId('folder-visibility-personal').check();
        await expect(page.getByTestId('folder-visibility-warning')).toHaveText('This folder and its photos will become private to you.');
        await page.getByTestId('folder-name-cancel').click();
        await expect(page.getByTestId('folder-name-dialog')).toHaveCount(0);
    });

    test('renaming to a taken name shows the message in the dialog', async ({ alicePage: page, folders }) => {
        const taken = folders.name('Taken');
        await folders.create('alice', taken);
        const id = await folders.create('alice', folders.name('Free'));
        await gotoReady(page, `/folders/${id}`);

        await page.getByTestId('folder-edit').click();
        await page.getByTestId('folder-name-input').fill(taken);
        await page.getByTestId('folder-name-confirm').click();
        await expect(page.getByTestId('folder-name-error')).toHaveText('A folder with this name already exists');
        await expect(page.getByTestId('folder-name-dialog')).toBeVisible();

        await page.getByTestId('folder-name-input').fill('bad/name');
        await page.getByTestId('folder-name-confirm').click();
        await expect(page.getByTestId('folder-name-error')).toContainText('can\'t contain');
        // Typing clears the message
        await page.getByTestId('folder-name-input').fill('fine');
        await expect(page.getByTestId('folder-name-error')).toBeHidden();
    });

    test('delete an empty folder', async ({ alicePage: page, folders }) => {
        const name = folders.name('Doomed');
        const id = await folders.create('alice', name);
        await gotoReady(page, `/folders/${id}`);

        await page.getByTestId('folder-more').click();
        await page.getByTestId('folder-delete').click();
        await expect(page.getByTestId('app-dialog')).toContainText(name);
        await page.getByTestId('confirm-accept').click();

        await expect(page).toHaveURL(/\/folders$/);
        await expect(page.getByTestId('toast')).toHaveText(/Folder deleted/);
        await expect(card(page, name)).toHaveCount(0);
        // SQLite may hand the freed id to a folder a parallel spec creates, so check the name, not the status
        expect(await (await page.request.get(`/folders/${id}`)).text()).not.toContain(name);
    });

    test('a folder that only has trashed photos can not be deleted', async ({ alicePage: page, folders }) => {
        const id = await folders.create('alice', folders.name('Trashed inside'));
        const photoId = await folders.upload('alice', id);
        const alice = await folders.as('alice');
        expect((await alice.post('/api/trash', { data: [photoId] })).ok()).toBe(true);

        try {
            await gotoReady(page, `/folders/${id}`);
            await expect(page.getByTestId('folder-count')).toHaveText('0 photos');
            await page.getByTestId('folder-more').click();
            await page.getByTestId('folder-delete').click();
            await page.getByTestId('confirm-accept').click();

            await expect(page.getByTestId('toast')).toHaveText(/Move or delete the photos in this folder first/);
            await expect(page).toHaveURL(new RegExp(`/folders/${id}$`));
        } finally {
            await alice.delete(`/api/delete/${photoId}`);
        }
    });

});

test.describe('folder page grid', () => {
    /** Ids of the non-trashed seeded photos of a folder */
    const folderPhotos = (name: string) => Object.values(getSeed().photos)
        .filter((p) => p.folderId === folderId(name) && !p.trashed)
        .map((p) => String(p.id))
        .sort();
    const tileIds = async (page: Page) =>
        (await page.getByTestId('photo-tile').evaluateAll((tiles) => tiles.map((t) => (t as HTMLElement).dataset.photoId!)))
            .sort();

    async function gotoFolderGrid(page: Page, id: number) {
        await gotoReady(page, `/folders/${id}`);
        await expect(page.getByTestId('photo-grid')).toHaveAttribute('data-ready', '');
    }

    test("shows the folder's photos", async ({ alicePage: page }) => {
        await gotoFolderGrid(page, folderId('Holiday'));
        const expected = folderPhotos('Holiday');
        expect(expected.length).toBeGreaterThan(0);
        await expect(page.getByTestId('photo-grid')).toHaveAttribute('data-context', `folder:${folderId('Holiday')}`);
        await expect(page.getByTestId('photo-tile')).toHaveCount(expected.length);
        expect(await tileIds(page)).toEqual(expected);
        await expect(page.getByTestId('grid-empty')).toBeHidden();
        await expect(page.getByTestId('folder-count')).toHaveText(`${expected.length} photos`);
    });

});
