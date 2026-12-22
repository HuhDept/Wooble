// True while the page may still hold text the user typed. Runs after Enter, which may have sent it.
(() => {
  let focused = document.activeElement;
  while (focused?.shadowRoot?.activeElement) focused = focused.shadowRoot.activeElement;
  // Focus left the field or sits in a frame this script cannot see, so nothing is known.
  if (!focused || focused === document.body || focused instanceof HTMLIFrameElement) return true;
  const typed = (field) => field.isContentEditable
    ? field.textContent.trim() !== ''
    : 'defaultValue' in field && field.type !== 'password' && field.value !== field.defaultValue;
  return typed(focused)
    || [...document.querySelectorAll('input, textarea, [contenteditable]')].some(typed);
})()
