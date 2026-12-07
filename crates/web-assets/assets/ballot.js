// Client flow for reviewing and sealing one ballot (M6.3).
(function () {
  "use strict";
  var root = document.getElementById("ballot");
  if (!root) return;
  var sessionId = root.getAttribute("data-session");
  var publicKey = root.getAttribute("data-public-key");
  var csrf = root.getAttribute("data-csrf");
  var form = document.getElementById("ballot-choice");
  var review = document.getElementById("ballot-review");
  var choiceText = document.getElementById("choice-text");
  var error = document.getElementById("ballot-error");
  var codeKey = "evote-inclusion-" + sessionId;
  var code;
  try {
    code = window.sessionStorage.getItem(codeKey) || window.EvoteSeal.newInclusionCode();
    window.sessionStorage.setItem(codeKey, code);
  } catch (ignored) {
    error.textContent = "This browser cannot safely keep the receipt code. Voting is unavailable.";
    form.hidden = true;
    return;
  }
  // Move focus (and the screen reader) to the new step, and back to the top.
  function focusHeading(id) {
    var heading = document.getElementById(id);
    if (heading) {
      heading.focus();
      if (heading.scrollIntoView) heading.scrollIntoView({ block: "start" });
    }
  }
  // Highlight the chosen card even where CSS :has() is unsupported.
  form.addEventListener("change", function () {
    var cards = form.querySelectorAll(".choice");
    for (var i = 0; i < cards.length; i += 1) {
      var input = cards[i].querySelector("input");
      cards[i].classList.toggle("is-selected", !!(input && input.checked));
    }
  });
  function selected() {
    var item = form.querySelector("input[name=choice]:checked");
    return item ? Number(item.value) : null;
  }
  function nameFor(value) {
    if (value === 0) return "Abstain";
    var item = form.querySelector('input[name="choice"][value="' + value + '"]');
    return item ? item.getAttribute("data-name") : "";
  }
  function showReceipt(receipt) {
    if (!receipt || receipt.inclusion_code !== code || !/^[0-9a-f]{64}$/.test(receipt.receipt_stamp)) {
      error.textContent = "Your ballot was submitted, but the receipt could not be displayed. Ask a helper at the desk.";
      return;
    }
    var receiptCode = code;
    var stamp = receipt.receipt_stamp;
    document.getElementById("receipt-code").textContent = receiptCode;
    document.getElementById("receipt-stamp").textContent = stamp;
    var canvas = document.getElementById("receipt-qr");
    try {
      var payload = "EVOTE1:" + receiptCode + ":" + stamp;
      var qr = window.qrcodegen.QrCode.encodeText(payload, window.qrcodegen.QrCode.Ecc.MEDIUM);
      var scale = 5;
      var border = 4;
      canvas.width = canvas.height = (qr.size + border * 2) * scale;
      var context = canvas.getContext("2d");
      context.fillStyle = "#fff";
      context.fillRect(0, 0, canvas.width, canvas.height);
      context.fillStyle = "#000";
      for (var y = 0; y < qr.size; y++) {
        for (var x = 0; x < qr.size; x++) {
          if (qr.getModule(x, y)) context.fillRect((x + border) * scale, (y + border) * scale, scale, scale);
        }
      }
    } catch (ignored) {
      canvas.hidden = true;
    }
    document.getElementById("ballot-content").hidden = true;
    form.replaceChildren();
    choiceText.textContent = "";
    document.getElementById("receipt").hidden = false;
    error.textContent = "";
    window.sessionStorage.removeItem(codeKey);
    window.sessionStorage.removeItem("evote-sealed-" + sessionId);
    code = null;
    focusHeading("receipt-heading");
    var lock = function () { window.location.assign("/vote/unlock"); };
    document.getElementById("receipt-done").addEventListener("click", lock);
    window.setTimeout(lock, 60000);
  }
  form.addEventListener("submit", function (event) {
    event.preventDefault();
    var value = selected();
    if (value === null) {
      error.textContent = "Choose a nominee or abstain before continuing.";
      return;
    }
    error.textContent = "";
    choiceText.textContent = nameFor(value);
    form.hidden = true;
    review.hidden = false;
    review.setAttribute("data-choice", String(value));
    focusHeading("review-heading");
  });
  document.getElementById("edit-choice").addEventListener("click", function () {
    review.hidden = true;
    form.hidden = false;
    error.textContent = "";
    var checked = form.querySelector("input[name=choice]:checked");
    if (checked) checked.focus();
  });
  var submitButton = document.getElementById("submit-ballot");
  function reenable() {
    submitButton.disabled = false;
    submitButton.textContent = "Yes, submit my ballot";
  }
  submitButton.addEventListener("click", function () {
    if (submitButton.disabled) return;
    var value = Number(review.getAttribute("data-choice"));
    var sealed;
    try {
      sealed = window.EvoteSeal.sealBallot(Number(sessionId), value, publicKey);
    } catch (ignored) {
      error.textContent = "This browser cannot securely seal the ballot. Check that secure random numbers are available.";
      return;
    }
    var body = new URLSearchParams({ csrf: csrf, inclusion_code: code, sealed_payload: sealed });
    submitButton.disabled = true;
    submitButton.textContent = "Sending your ballot...";
    error.textContent = "";
    fetch("/vote/submit", { method: "POST", credentials: "same-origin", body: body })
      .then(function (response) {
        if (response.status === 200) {
          sealed = null;
          body = null;
          return response.json().then(showReceipt);
        }
        if (response.status !== 503) reenable();
        if (response.status === 409) {
          error.textContent = "A ballot has already been recorded for you in this session.";
        } else if (response.status === 403) {
          error.textContent = "You are not eligible to vote in this position.";
        } else if (response.status === 400) {
          error.textContent = "This ballot could not be accepted. Ask a helper at the desk.";
        } else if (response.status === 410) {
          error.textContent = "Voting for this position has closed. Your ballot was not recorded.";
        } else if (response.status === 503) {
          var wait = response.headers.get("Retry-After") || "2";
          error.textContent = "The server is busy. Retrying in " + wait + " seconds.";
          window.setTimeout(function () { reenable(); submitButton.click(); }, Number(wait) * 1000);
        } else {
          error.textContent = "The ballot could not be submitted. Your choice is still available; please try again.";
        }
      })
      .catch(function () {
        reenable();
        error.textContent = "Connection lost. Press the button again to retry. Your vote will not be counted twice.";
      });
  });
})();
