/** Points the `<use>` of an icon inside `container` at another sprite symbol */
export function setIcon(container, name) {
    const use = container.querySelector('use');
    use.setAttribute('href', use.getAttribute('href').replace(/#.*$/, `#${name}`));
}

export const reducedMotion = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
