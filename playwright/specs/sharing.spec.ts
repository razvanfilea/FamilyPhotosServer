import { expect, gotoReady } from '../fixtures/auth';
import { test } from '../fixtures/folders';
import { USERS } from '../harness/users.mjs';

/** Everyone alice can share with */
const OTHER_USERS = USERS.filter((u) => u.id !== 'alice').map((u) => u.id);

const dialog = (page: import('@playwright/test').Page) => page.getByTestId('sharing-dialog');
const member = (page: import('@playwright/test').Page, name: string) =>
    page.getByTestId('sharing-member').filter({ hasText: name });

test.describe('sharing', () => {
    test('add a member, change the permission, remove them', async ({ alicePage: page, bobPage, folders }) => {
        const name = folders.name('Shared by e2e');
        const id = await folders.create('alice', name);
        await gotoReady(page, `/folders/${id}`);
        await expect(page.getByTestId('folder-badge')).toContainText('Personal');

        // Add bob: view only, no expiry
        await page.getByTestId('folder-share').click();
        await expect(page.getByRole('heading', { name: 'Manage access' })).toBeVisible();
        await expect(page.getByTestId('sharing-owner')).toContainText('Alice');
        await expect(page.getByTestId('sharing-owner')).toContainText('Owner');
        await page.getByTestId('sharing-add').click();
        await expect(page.getByTestId('sharing-member-expiry')).toHaveValue('none');
        await expect(page.getByTestId('sharing-add-user')).toHaveCount(OTHER_USERS.length);
        await page.getByRole('button', { name: 'Add Bob' }).click();
        await expect(page.getByTestId('toast')).toHaveText(/Member added/);
        await expect(member(page, 'Bob').getByTestId('sharing-permission')).toHaveText('View only');
        await expect(member(page, 'Bob').getByTestId('sharing-expiry-label')).toHaveCount(0);
        // The panel closes, like the app's
        await expect(page.getByTestId('sharing-add')).toBeVisible();
        await expect(page.getByTestId('sharing-add-user').first()).toBeHidden();
        await expect(page.getByTestId('folder-badge')).toContainText('Shared (1)');

        // He sees it under Shared, without upload
        await gotoReady(bobPage, '/folders?filter=shared');
        await expect(bobPage.getByTestId('folder-card').filter({ hasText: name })).toHaveAttribute('data-type', 'shared');
        await bobPage.getByTestId('folder-card').filter({ hasText: name }).click();
        await expect(bobPage.getByTestId('folder-title')).toHaveText(name);
        await expect(bobPage.getByTestId('folder-upload')).toHaveCount(0);
        await expect(bobPage.getByTestId('folder-page')).toHaveAttribute('data-can-delete', 'false');

        // Can upload & delete
        await member(page, 'Bob').getByTestId('sharing-member-menu').click();
        await expect(member(page, 'Bob').getByTestId('sharing-permission-view')).toHaveAttribute('aria-checked', 'true');
        await member(page, 'Bob').getByTestId('sharing-permission-upload-delete').click();
        await expect(page.getByTestId('toast').last()).toHaveText(/Permissions updated/);
        await expect(member(page, 'Bob').getByTestId('sharing-permission')).toHaveText('Can upload & delete');
        await expect(member(page, 'Bob').getByTestId('sharing-permission-view')).toBeHidden();

        await bobPage.reload();
        await expect(bobPage.getByTestId('folder-upload')).toBeVisible();
        await expect(bobPage.getByTestId('folder-page')).toHaveAttribute('data-can-delete', 'true');

        // Can upload only
        await member(page, 'Bob').getByTestId('sharing-member-menu').click();
        await expect(member(page, 'Bob').getByTestId('sharing-permission-upload-delete')).toHaveAttribute('aria-checked', 'true');
        await member(page, 'Bob').getByTestId('sharing-permission-upload').click();
        await expect(member(page, 'Bob').getByTestId('sharing-permission')).toHaveText('Can upload');

        // Remove him
        await member(page, 'Bob').getByTestId('sharing-member-menu').click();
        await member(page, 'Bob').getByTestId('sharing-remove').click();
        await expect(page.getByTestId('toast').last()).toHaveText(/Member removed/);
        await expect(page.getByTestId('sharing-member')).toHaveCount(0);
        await expect(page.getByTestId('folder-badge')).toContainText('Personal');

        const response = await bobPage.goto(`/folders/${id}`);
        expect(response?.status()).toBe(404);
    });

    test('a member added with an expiry', async ({ alicePage: page, folders }) => {
        const id = await folders.create('alice', folders.name('Expiring'));
        await gotoReady(page, `/folders/${id}`);
        await page.getByTestId('folder-share').click();
        await page.getByTestId('sharing-add').click();
        await page.getByTestId('sharing-member-expiry').selectOption('7');
        await page.getByRole('button', { name: 'Add Bob' }).click();
        await expect(page.getByTestId('toast')).toHaveText(/Member added/);
        await expect(member(page, 'Bob').getByTestId('sharing-permission')).toHaveText('View only');
        await expect(member(page, 'Bob').getByTestId('sharing-expiry-label')).toHaveText(/^Expires on \d{1,2} \w{3} \d{4}$/);
    });

    test('a member added with a custom expiry date', async ({ alicePage: page, folders }) => {
        const id = await folders.create('alice', folders.name('Until'));
        await gotoReady(page, `/folders/${id}`);
        await page.getByTestId('folder-share').click();
        await page.getByTestId('sharing-add').click();
        const date = page.getByTestId('sharing-member-expiry-date');
        await expect(date).toBeHidden();
        await page.getByTestId('sharing-member-expiry').selectOption('custom');
        await expect(date).toBeVisible();
        await date.fill('2099-03-04');
        await page.getByRole('button', { name: 'Add Bob' }).click();
        await expect(page.getByTestId('toast')).toHaveText(/Member added/);
        await expect(member(page, 'Bob').getByTestId('sharing-expiry-label')).toHaveText('Expires on 4 Mar 2099');
    });

    test('one add panel is open at a time, and menus close', async ({ alicePage: page, folders }) => {
        const id = await folders.create('alice', folders.name('Panels'));
        await gotoReady(page, `/folders/${id}`);
        await page.getByTestId('folder-share').click();
        await page.getByTestId('sharing-add').click();
        await expect(page.getByTestId('sharing-add-user').first()).toBeVisible();
        await page.getByTestId('sharing-link-add').click();
        await expect(page.getByTestId('sharing-link-create')).toBeVisible();
        await expect(page.getByTestId('sharing-add-user').first()).toBeHidden();
        await expect(page.getByTestId('sharing-add')).toBeVisible();

        await page.getByTestId('sharing-add').click();
        await page.getByRole('button', { name: 'Add Bob' }).click();
        await expect(page.getByTestId('toast')).toHaveText(/Member added/);
        await member(page, 'Bob').getByTestId('sharing-member-menu').click();
        await expect(member(page, 'Bob').getByTestId('sharing-remove')).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(member(page, 'Bob').getByTestId('sharing-remove')).toBeHidden();
        await expect(dialog(page)).toBeVisible();
    });
});
