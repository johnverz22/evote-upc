// Live session state for the voter pages (docs/implementation-tasks.md M5.3).
//
// Server-sent events with backoff, a jittered polling fallback, a countdown
// from performance.now() (display only: the server's monotonic deadline rules),
// and showing the ballot link while voting is open. No inline script, no eval, no markup is built
// here: text goes in with textContent and blocks are shown or hidden.
(function () {
  "use strict";

  var root = document.getElementById("session-live");
  if (!root) {
    return;
  }
  var wantsBallot = root.getAttribute("data-ballot") === "1";
  var ballotLink = document.getElementById("ballot-link");
  // Only the venue display has this block (M7.5). Its markup is rendered by the
  // server, so a change of published result reloads the page instead of
  // building markup here.
  var resultBlock = document.getElementById("result-block");

  var current = null;
  var receivedAt = 0;
  var stream = null;
  var backoffMs = 1000;
  var reconnectTimer = null;
  var pollTimer = null;
  var polling = false;

  function setText(field, value) {
    var nodes = root.querySelectorAll('[data-field="' + field + '"]');
    for (var i = 0; i < nodes.length; i += 1) {
      nodes[i].textContent = value;
    }
  }

  function format(ms) {
    var total = Math.max(0, Math.ceil(ms / 1000));
    var minutes = Math.floor(total / 60);
    var seconds = total % 60;
    return minutes + ":" + (seconds < 10 ? "0" : "") + seconds;
  }

  function showCountdown() {
    if (current && current.phase === "open") {
      var left = current.remaining_ms - (performance.now() - receivedAt);
      setText("countdown", format(left));
    }
  }

  // The ballot link appears as soon as voting opens.
  function updateBallot(state) {
    if (!wantsBallot || !ballotLink) {
      return;
    }
    ballotLink.hidden = state.phase !== "open";
  }

  function apply(state) {
    if (current && state.version < current.version) {
      return;
    }
    current = state;
    receivedAt = performance.now();
    if (resultBlock) {
      var resultId = state.result ? String(state.result.id) : "";
      if (resultId !== resultBlock.getAttribute("data-result-id")) {
        window.location.reload();
        return;
      }
    }
    var blocks = root.querySelectorAll("[data-phase]");
    for (var i = 0; i < blocks.length; i += 1) {
      blocks[i].hidden = blocks[i].getAttribute("data-phase") !== state.phase;
    }
    if (state.position_title !== null) {
      if (state.election !== null) {
        setText("election", state.election);
      }
      setText("title", state.position_title);
      setText("scope", state.scope);
      if (state.stage_label !== null) {
        setText("stage_label", state.stage_label);
      }
    }
    showCountdown();
    updateBallot(state);
  }

  function poll() {
    return window
      .fetch("/session/state", { cache: "no-store", credentials: "same-origin" })
      .then(function (response) {
        return response.ok ? response.json() : null;
      })
      .then(function (state) {
        if (state) {
          apply(state);
        }
      })
      .catch(function () {});
  }

  // Polling every 10 seconds with a random spread of 5 to 15 seconds.
  function schedulePoll() {
    window.clearTimeout(pollTimer);
    if (!polling) {
      return;
    }
    pollTimer = window.setTimeout(function () {
      poll().then(schedulePoll);
    }, 5000 + Math.random() * 10000);
  }

  function setPolling(on) {
    if (on === polling) {
      return;
    }
    polling = on;
    if (on) {
      poll().then(schedulePoll);
    } else {
      window.clearTimeout(pollTimer);
    }
  }

  function closeStream() {
    if (stream) {
      stream.close();
      stream = null;
    }
  }

  function scheduleReconnect() {
    window.clearTimeout(reconnectTimer);
    var wait = backoffMs * (0.5 + Math.random());
    backoffMs = Math.min(backoffMs * 2, 60000);
    reconnectTimer = window.setTimeout(openStream, wait);
  }

  function openStream() {
    closeStream();
    if (!window.EventSource || document.hidden) {
      setPolling(true);
      return;
    }
    stream = new window.EventSource("/session/events");
    stream.onmessage = function (event) {
      backoffMs = 1000;
      setPolling(false);
      try {
        apply(JSON.parse(event.data));
      } catch (ignored) {
        // A malformed event is skipped; the next one replaces it.
      }
    };
    stream.onerror = function () {
      closeStream();
      setPolling(true);
      scheduleReconnect();
    };
  }

  document.addEventListener("visibilitychange", function () {
    window.clearTimeout(reconnectTimer);
    if (document.hidden) {
      closeStream();
      setPolling(true);
    } else {
      poll();
      openStream();
    }
  });

  window.setInterval(showCountdown, 250);
  openStream();
})();
