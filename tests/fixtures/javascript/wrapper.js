/**
 * A CommonJS module: the whole body is one closure.
 *
 * Nothing here is visible to a scanner that treats the statement as opaque, and
 * that was the failure this file exists to prevent — a 622-line module
 * summarised to zero items. The items below must all be found, and the wrapper
 * itself is not an item of its own because it has no name.
 */

// The bare form: an arrow function, invoked immediately.
(() => {
  const DESIGN_WIDTH = 1920;

  function scaleTo(width) {
    return width / DESIGN_WIDTH;
  }

  class Stage {
    mount() {}
    unmount() {}
  }

  if (typeof customElements !== 'undefined') {
    customElements.define('x-stage', Stage);
  }
})();
