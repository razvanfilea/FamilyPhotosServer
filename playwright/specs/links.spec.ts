import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, gotoReady, userPage } from '../fixtures/auth';
import { test } from '../fixtures/folders';

// kim's photos are only these specs': the other specs count alice's

test.describe('links', () => {
    test('create a link, open it without an account, remove it', async ({ browser, baseURL, folders }, testInfo) => {
        const name = folders.name('Linked');
        const id = await folders.create('kim', name);
        const photoId = await folders.upload('kim', id);
        const page = await userPage(browser, testInfo, 'kim');

        await gotoReady(page, `/folders/${id}`);
        await page.getByTestId('folder-share').click();
        await page.getByTestId('sharing-link-add').click();
        await page.getByTestId('sharing-link-expiry-select').selectOption('7');
        await page.getByTestId('sharing-link-create').click();
        await expect(page.getByTestId('toast')).toHaveText(/Link created/);
        const link = page.getByTestId('sharing-link');
        await expect(link).toHaveCount(1);
        await expect(link.getByTestId('sharing-link-access')).toHaveText('Can view');
        await expect(link.getByTestId('sharing-link-expiry')).toHaveText(/^Expires on \d{1,2} \w{3} \d{4}$/);
        const url = await link.getAttribute('data-url');
        expect(url).toMatch(new RegExp(`^${baseURL}/s/[0-9a-f]{32}$`));
        await link.getByTestId('sharing-link-qr').click();
        await expect(link.getByTestId('sharing-link-qr-code').locator('svg')).toBeVisible();
        await expect(link.getByTestId('sharing-link-qr-code')).toContainText(url!);
        await link.getByRole('button', { name: 'Close' }).click();
        await expect(link.getByTestId('sharing-link-qr-code')).toHaveCount(0);
        // Members are untouched: a link isn't one
        await expect(page.getByTestId('sharing-member')).toHaveCount(0);

        const guestContext = await browser.newContext({ baseURL, serviceWorkers: 'block' });
        const guest = await guestContext.newPage();
        try {
            await gotoReady(guest, url!);
            await expect(guest.getByTestId('link-title')).toHaveText(name);
            await expect(guest.getByTestId('link-count')).toHaveText('1 photo');
            await expect(guest.getByTestId('link-owner')).toHaveText('Shared by Kim');
            await expect(guest.getByTestId('photo-grid')).toHaveAttribute('data-ready', '');
            await expect(guest.getByTestId('photo-tile')).toHaveCount(1);
            await expect(guest.getByTestId('nav-rail')).toHaveCount(0);

            // The viewer only shows, downloads and gives the details (Share needs a browser that shares files)
            await guest.getByTestId('photo-tile').click();
            const viewer = guest.getByTestId('viewer');
            await expect(viewer).toHaveAttribute('data-photo-id', String(photoId));
            await expect(guest).toHaveURL(new RegExp(`/s/[0-9a-f]{32}\\?photo=${photoId}$`));
            await expect(guest.locator('.viewer-slide.is-current .viewer-slide__screen.is-ready')).toHaveCount(1);
            for (const hidden of ['viewer-favorite', 'viewer-delete', 'viewer-move']) {
                await expect(guest.getByTestId(hidden)).toBeHidden();
            }
            await guest.getByTestId('viewer-info').click();
            const panel = guest.getByTestId('viewer-info-panel');
            await expect(panel.getByTestId('viewer-info-type')).toContainText('Image');
            // The guest can't open the folder page
            await expect(panel.getByTestId('viewer-info-folder')).toContainText(name);
            await expect(panel.getByTestId('viewer-info-folder').getByRole('link')).toHaveCount(0);
            await expect(panel.getByTestId('viewer-info-visibility')).toContainText('Shared by Kim');
            await guest.getByTestId('viewer-info-close').click();
            await guest.getByTestId('viewer-more').click();
            const [download] = await Promise.all([
                guest.waitForEvent('download'),
                guest.getByTestId('viewer-download').click(),
            ]);
            expect(download.url()).toMatch(new RegExp(`/api/s/[0-9a-f]{32}/download/${photoId}$`));

            // The deep link opens the photo too
            await gotoReady(guest, `${url}?photo=${photoId}`);
            await expect(viewer).toHaveAttribute('data-photo-id', String(photoId));

            // A view link has no "Add photos"
            await expect(guest.getByTestId('link-add-photos')).toHaveCount(0);

            // Removing the link stops it at once
            await link.getByTestId('sharing-link-remove').click();
            await expect(link).toContainText('Anyone with this link will lose access to the folder.');
            await link.getByTestId('sharing-link-remove-confirm').click();
            await expect(page.getByTestId('toast').last()).toHaveText(/Link deleted/);
            await expect(page.getByTestId('sharing-link')).toHaveCount(0);
            const response = await guest.goto(url!);
            expect(response?.status()).toBe(404);
            const preview = await guest.request.get(`${url!.replace('/s/', '/api/s/')}/preview/${photoId}`);
            expect(preview.status()).toBe(404);
        } finally {
            await guestContext.close();
            await page.context().close();
        }

        // So the fixture can delete the folder
        const kim = await folders.as('kim');
        await kim.post('/api/trash', { data: [photoId] });
        await kim.delete(`/api/delete/${photoId}`);
    });

    test('a link that can add photos takes a guest\'s photos', async ({ browser, baseURL, folders }, testInfo) => {
        const name = folders.name('Drop box');
        const id = await folders.create('kim', name);
        const page = await userPage(browser, testInfo, 'kim');

        await gotoReady(page, `/folders/${id}`);
        await page.getByTestId('folder-share').click();
        await page.getByTestId('sharing-link-add').click();
        const expiry = page.getByTestId('sharing-link-expiry-select');
        await expect(expiry).toHaveValue('1');
        await expiry.selectOption('none');
        await page.getByTestId('sharing-link-allow-upload').check();
        // No "No expiry" for these links
        await expect(expiry).toHaveValue('7');
        await expect(expiry.locator('option[value="none"]')).toBeDisabled();
        await expect(expiry.locator('option[value="90"]')).toBeEnabled();
        // A custom date later than the cap goes back to 7 days too
        await page.getByTestId('sharing-link-allow-upload').uncheck();
        await expiry.selectOption('custom');
        const date = page.getByTestId('sharing-link-expiry-select-date');
        await date.fill('2099-01-01');
        await page.getByTestId('sharing-link-allow-upload').check();
        await expect(expiry).toHaveValue('7');
        await expect(date).toBeHidden();
        await expiry.selectOption('custom');
        await expect(date).toHaveAttribute('max', /^\d{4}-\d{2}-\d{2}$/);
        await expiry.selectOption('7');
        await page.getByTestId('sharing-link-create').click();
        await expect(page.getByTestId('toast')).toHaveText(/Link created/);
        const link = page.getByTestId('sharing-link');
        await expect(link.getByTestId('sharing-link-access')).toHaveText('Can view and add photos');
        const url = await link.getAttribute('data-url');

        const guestContext = await browser.newContext({ baseURL, serviceWorkers: 'block' });
        const guest = await guestContext.newPage();
        try {
            await gotoReady(guest, url!);
            await expect(guest.getByTestId('link-count')).toHaveText('0 photos');
            const kite = readFileSync(join(__dirname, '../fixtures/photos/public/kite.jpg'));
            await guest.getByTestId('link-upload-input').setInputFiles([
                { name: 'party.jpg', mimeType: 'image/jpeg', buffer: Buffer.concat([kite, Buffer.from(name)]) },
                { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('notes') },
            ]);
            const status = guest.getByTestId('link-upload-status');
            await expect(status).toContainText('1 photo added');
            await expect(status).toContainText("1 couldn't be added: Only photos and videos can be added");
            await guest.getByTestId('link-upload-done').click();
            await expect(guest.getByTestId('link-count')).toHaveText('1 photo');
            await expect(guest.getByTestId('photo-tile')).toHaveCount(1);
        } finally {
            await guestContext.close();
            await page.context().close();
        }

        // The photo is kim's: she can delete it forever
        const kim = await folders.as('kim');
        const photos = await (await kim.get(url!.replace('/s/', '/api/s/'))).json();
        const photoId = photos.photos[0].id;
        await kim.post('/api/trash', { data: [photoId] });
        expect((await kim.delete(`/api/delete/${photoId}`)).ok()).toBe(true);
        const shares = await (await kim.get(`/api/sharing/folder/${id}`)).json();
        for (const share of shares) await kim.delete(`/api/sharing/${share.id}`);
    });

    test('the people a folder is shared with see no links', async ({ alicePage: page, bobPage, folders }) => {
        const id = await folders.create('alice', folders.name('Linked and shared'));
        const request = await folders.as('alice');
        await request.post('/api/sharing', { data: { folder_id: id, grantee_id: 'bob' } });
        await request.post('/api/sharing', { data: { folder_id: id } });

        await gotoReady(page, `/folders/${id}`);
        await page.getByTestId('folder-share').click();
        await expect(page.getByTestId('sharing-link')).toHaveCount(1);

        await gotoReady(bobPage, `/folders/${id}`);
        await bobPage.getByTestId('folder-access').click();
        await expect(bobPage.getByTestId('sharing-dialog')).toBeVisible();
        await expect(bobPage.getByTestId('sharing-link')).toHaveCount(0);
        await expect(bobPage.getByTestId('sharing-link-add')).toHaveCount(0);

        const shares = await (await request.get(`/api/sharing/folder/${id}`)).json();
        for (const share of shares) await request.delete(`/api/sharing/${share.id}`);
    });
});
