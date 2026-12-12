/**
 * The named form: a `var`-bound wrapper. This is the shape most browser
 * libraries use, and it is *both* a binding worth its own item and the only
 * place the module's real structure lives, so both must be reported.
 */
/* eslint-disable */
var jumpTo = (function init() {
  var missing = ['.cbranch-no'];

  function toggle(index) {
    missing.push(index);
  }

  function makeCurrent() {
    return missing.length;
  }

  return { toggle, makeCurrent };
})();
