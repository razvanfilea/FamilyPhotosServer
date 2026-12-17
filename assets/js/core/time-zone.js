// Every date on the web is in the server's time zone (its `TZ`), named by `<html data-tz>`, like the dates
// the server renders. Without one (no page, or a POSIX `TZ` rule), the browser's own zone is used.

const formatters = new Map();

function pageZone() {
    return globalThis.document?.documentElement.dataset.tz || undefined;
}

function formatter(timeZone) {
    let format = formatters.get(timeZone);
    if (!format) {
        format = new Intl.DateTimeFormat('en-GB', {
            timeZone,
            hourCycle: 'h23',
            weekday: 'long',
            year: 'numeric',
            month: 'numeric',
            day: 'numeric',
            hour: 'numeric',
            minute: 'numeric',
            second: 'numeric',
        });
        formatters.set(timeZone, format);
    }
    return format;
}

/**
 * The wall clock of a unix time in the server's zone
 * @returns {{year: number, month: number, day: number, hour: number, minute: number, second: number, weekday: string}}
 */
export function zonedParts(unixSeconds) {
    const parts = {};
    for (const { type, value } of formatter(pageZone()).formatToParts(new Date(unixSeconds * 1000))) {
        parts[type] = type === 'weekday' ? value : Number(value);
    }
    return parts;
}

/** The unix time of a wall clock time in the server's zone (month 1-12) */
export function fromZoned(year, month, day, hour, minute) {
    const wall = Date.UTC(year, month - 1, day, hour, minute) / 1000;
    const offset = (unix) => {
        const p = zonedParts(unix);
        return Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute, p.second) / 1000 - unix;
    };
    // The offset at the guess, corrected once for a guess on the other side of a DST change
    return wall - offset(wall - offset(wall));
}
