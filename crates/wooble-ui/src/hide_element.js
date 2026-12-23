// Selectors for the element at a point of the page and for its parents, from the inside out, one per line.
// The browser puts `const at = [x, y];` before this, with both numbers from 0 to 1.
const safe = /^[A-Za-z_][A-Za-z0-9_-]{0,60}$/;
const tag = (node) => (/^[a-z][a-z0-9-]*$/.test(node.localName) ? node.localName : null);
const one = (selector) => document.querySelectorAll(selector).length === 1;

const selectorOf = (node) => {
  if (node === document.body) return 'body';
  const name = tag(node);
  if (!name || !node.parentElement) return null;
  if (safe.test(node.id) && one('#' + node.id)) return '#' + node.id;
  const classes = [...node.classList].filter((name) => safe.test(name)).slice(0, 4);
  const own = [name, ...classes].join('.');
  if (classes.length && one(own)) return own;
  const parent = selectorOf(node.parentElement);
  if (!parent) return null;
  const twins = [...node.parentElement.children].filter((other) => other.localName === name);
  return parent + ' > ' + name + ':nth-of-type(' + (twins.indexOf(node) + 1) + ')';
};

const found = [];
let node = document.elementFromPoint(at[0] * innerWidth, at[1] * innerHeight);
let size = '';
while (node && node !== document.body && node !== document.documentElement && found.length < 12) {
  const selector = selectorOf(node);
  const box = node.getBoundingClientRect();
  const now = [box.x, box.y, box.width, box.height].map(Math.round).join();
  if (selector) {
    // A wrapper of the same size would look like a step that does nothing.
    if (now === size) found.pop();
    found.push(selector);
    size = now;
  }
  node = node.parentElement;
}
return found.join('\n');
