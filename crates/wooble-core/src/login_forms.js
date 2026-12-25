// Finds the sign-in form of the page. The browser runs this together with one of the last lines in
// `logins.rs`. The page never calls anything here and gets no way to ask for a password.
const shown = (field) => {
  if (field.disabled || field.getClientRects().length === 0) return false;
  if (typeof getComputedStyle === 'function') {
    const style = getComputedStyle(field);
    if (
      style.display === 'none' ||
      style.visibility === 'hidden' ||
      style.visibility === 'collapse' ||
      parseFloat(style.opacity) === 0
    ) {
      return false;
    }
  }
  return true;
};

const findPasswords = () => [...document.querySelectorAll('input[type=password]')].filter(shown);

const nameField = (password) => {
  const fields = [...(password?.form ?? document).querySelectorAll('input')];
  const end = password ? fields.indexOf(password) : fields.length;
  const before = fields.slice(0, end < 0 ? fields.length : end);
  const hint = (field) => field.autocomplete === 'username' || field.autocomplete === 'email';
  const plain = (field) => ['text', 'email', 'tel'].includes(field.type) && shown(field);
  // A second step of a sign-in often keeps the name in a hidden field.
  return before.findLast(hint) ?? before.findLast(plain);
};

const read = () => {
  const passwords = findPasswords();
  const filled = passwords.filter((field) => field.value);
  const form = document.activeElement?.form;
  const own = filled.filter((field) => form && field.form === form);
  // The last one is the new password when a form also asks for the old one.
  const password = (own.length ? own : filled).at(-1);
  if (!password) return '';
  const first = passwords.find((field) => field.form === password.form);
  return [location.origin, nameField(first)?.value.trim() ?? '', password.value].join('\n');
};

// A field that shows its password as text is still a password field.
const asks = () => {
  const passwords = findPasswords();
  const named = (field) => shown(field) && /pass|pwd/i.test([field.name, field.id, field.autocomplete].join(' '));
  return passwords.length > 0 || [...document.querySelectorAll('input:not([type=hidden])')].some(named) ? 'yes' : 'no';
};

const fill = (origin, name, secret) => {
  if (location.origin !== origin) return 'moved';
  const passwords = findPasswords();
  // Frameworks replace `value` on the element, the original setter makes them notice the change.
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  const put = (field, value) => {
    setter.call(field, value);
    for (const type of ['input', 'change']) field.dispatchEvent(new Event(type, { bubbles: true }));
  };
  const password = passwords.find((field) => field.autocomplete !== 'new-password' && !field.readOnly);
  const user = nameField(password);
  if (!password && user?.autocomplete !== 'username' && user?.autocomplete !== 'email') return 'none';
  if (user && name && shown(user) && !user.readOnly) put(user, name);
  if (password && !password.readOnly) put(password, secret);
  (password ?? user).focus();
  return 'filled';
};
