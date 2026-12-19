// No browser right-click menu (Back, Reload, Inspect…): this is an app. The page's own menus still work: this only cancels
// the default, in the capture phase so it happens whatever the page does, and leaves the event itself to the page.
window.addEventListener('contextmenu', (event) => event.preventDefault(), true);
