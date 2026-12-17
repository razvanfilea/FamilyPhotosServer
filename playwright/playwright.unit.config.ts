import { defineConfig } from '@playwright/test';

// Unit tests of the pure JS helpers: no browser and no server needed.
// Without a page, dates are in the process's time zone: use one with an offset and daylight saving time.
process.env.TZ = 'Europe/Bucharest';

export default defineConfig({
    testDir: './specs',
    testMatch: /unit-.*\.spec\.ts/,
    outputDir: '../node_modules/.cache/playwright/test-results-unit',
    reporter: 'list',
});
