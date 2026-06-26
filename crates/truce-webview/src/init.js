(function () {
  'use strict';

  var _values = {};
  var _listeners = {};

  function notify(id, value) {
    var fns = _listeners[id];
    if (fns) fns.forEach(function (fn) { fn(value); });
  }

  window.__truce__ = {
    // Called by Rust via evaluate_script() to push a param update.
    // id: integer param ID, normalized: 0..1, plain: raw value, formatted: display string
    _onParam: function (id, normalized, plain, formatted) {
      var value = { normalized: normalized, plain: plain, formatted: formatted };
      _values[id] = value;
      notify(id, value);
    },

    // Read current param state
    getParam: function (id) {
      return _values[id] ? _values[id].normalized : 0;
    },
    getParamPlain: function (id) {
      return _values[id] ? _values[id].plain : 0;
    },
    getParamFormatted: function (id) {
      return _values[id] ? _values[id].formatted : '';
    },

    // Subscribe to param changes. Returns the listener fn for use with removeParamChange.
    onParamChange: function (id, fn) {
      if (!_listeners[id]) _listeners[id] = [];
      _listeners[id].push(fn);
    },
    removeParamChange: function (id, fn) {
      if (_listeners[id]) {
        _listeners[id] = _listeners[id].filter(function (f) { return f !== fn; });
      }
    },

    // JS → Rust: automation gesture
    beginEdit: function (id) {
      window.ipc.postMessage(JSON.stringify({ type: 'begin_edit', id: id }));
    },
    setParam: function (id, normalized) {
      window.ipc.postMessage(JSON.stringify({ type: 'set_param', id: id, value: normalized }));
    },
    endEdit: function (id) {
      window.ipc.postMessage(JSON.stringify({ type: 'end_edit', id: id }));
    },
  };

  // Ask Rust to push the full param snapshot once the page is ready.
  window.addEventListener('load', function () {
    window.ipc.postMessage(JSON.stringify({ type: 'init' }));
  });
})();
