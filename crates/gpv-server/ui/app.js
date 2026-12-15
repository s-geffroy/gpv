// GP-V explorer page: no dependency, no data of its own; it calls the API
// of the server that serves it (docs/HTTP.md). Integers above 2^53 come
// as decimal strings (A04): they are only displayed, never computed with,
// except counts turned into percentages.
"use strict";

const START = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -";
const GLYPH = { K: "♔", Q: "♕", R: "♖", B: "♗", N: "♘", P: "♙",
                k: "♚", q: "♛", r: "♜", b: "♝", n: "♞", p: "♟" };
const $ = (id) => document.getElementById(id);

let token = sessionStorage.getItem("gpv-token") || "";
let flipped = false;
// The path walked from the first position: [{fen, san}], san of the move
// that led there (null for the first).
let path = [{ fen: START, san: null }];
let pending = null;

async function api(method, route, body) {
  const headers = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (token) headers.Authorization = "Bearer " + token;
  const res = await fetch(route, {
    method, headers, body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (res.status === 401) {
    $("token-box").hidden = false;
    $("token").focus();
    throw new Error("Jeton de lecture requis.");
  }
  if (!res.ok) {
    let message = res.status + " " + res.statusText;
    try { const e = await res.json(); message = e.error?.message || e.message || message; } catch (_) { /* not JSON */ }
    throw new Error(message);
  }
  const type = res.headers.get("Content-Type") || "";
  return type.includes("json") ? res.json() : res.text();
}

const num = (v) => (v === null || v === undefined ? 0 : Number(v));
const fmt = (v) => num(v).toLocaleString("fr-FR");

function drawBoard(fen) {
  const rows = fen.split(" ")[0].split("/");
  const squares = [];
  for (let r = 0; r < 8; r++) {
    const row = [];
    for (const c of rows[r] || "") {
      if (/[1-8]/.test(c)) for (let i = 0; i < Number(c); i++) row.push("");
      else row.push(c);
    }
    squares.push(row);
  }
  const board = $("board");
  board.replaceChildren();
  for (let i = 0; i < 64; i++) {
    const r = flipped ? 7 - Math.floor(i / 8) : Math.floor(i / 8);
    const f = flipped ? 7 - (i % 8) : i % 8;
    const piece = squares[r]?.[f] || "";
    const cell = document.createElement("div");
    cell.className = ((r + f) % 2 === 0 ? "l" : "d") + (piece ? (piece === piece.toUpperCase() ? " w" : " b") : "");
    cell.textContent = GLYPH[piece] || "";
    board.append(cell);
  }
  board.setAttribute("aria-label", "Échiquier : " + fen);
}

function lineText() {
  const sans = path.slice(1).map((p) => p.san);
  if (!sans.length) return "Position de départ";
  const side = path[0].fen.split(" ")[1];
  let n = 1, out = [], white = side === "w";
  if (!white) out.push("1…");
  for (const s of sans) {
    if (white) out.push(n + "." + s); else { out.push(s); n++; }
    white = !white;
  }
  return out.join(" ");
}

function bar(m) {
  const g = num(m.white_wins) + num(m.draws) + num(m.black_wins);
  const pct = (x) => (g ? (100 * num(x)) / g : 0);
  const el = document.createElement("div");
  el.className = "bar";
  for (const [cls, v, who] of [["w", m.white_wins, "Blancs"], ["d", m.draws, "nulle"], ["b", m.black_wins, "Noirs"]]) {
    const s = document.createElement("span");
    const p = pct(v);
    s.className = cls;
    s.style.width = p + "%";
    s.textContent = p >= 12 ? Math.round(p) + " %" : "";
    s.title = who + " : " + fmt(v) + " (" + p.toFixed(1) + " %)";
    el.append(s);
  }
  return el;
}

function meanElo(m) {
  const w = m.white_elo, b = m.black_elo;
  const parts = [];
  if (w) parts.push(w.mean);
  if (b) parts.push(b.mean);
  return parts.length ? parts.join(" / ") : "—";
}

function showMoves(e) {
  const body = $("moves").querySelector("tbody");
  body.replaceChildren();
  for (const m of e.moves) {
    const tr = document.createElement("tr");
    tr.tabIndex = 0;
    const cells = [m.san, fmt(m.games), null, meanElo(m)];
    cells.forEach((c, i) => {
      const td = document.createElement("td");
      if (i === 2) td.append(bar(m)); else td.textContent = c;
      if (i === 1) td.className = "n";
      tr.append(td);
    });
    tr.title = "Jouer " + m.san;
    const go = () => { if (m.fen_after) { path.push({ fen: m.fen_after, san: m.san }); load(); } };
    tr.addEventListener("click", go);
    tr.addEventListener("keydown", (ev) => { if (ev.key === "Enter" || ev.key === " ") { ev.preventDefault(); go(); } });
    body.append(tr);
  }
}

function showGames(e) {
  const list = $("games");
  list.replaceChildren();
  $("pgn").hidden = true;
  for (const g of e.top_games) {
    const li = document.createElement("li");
    const b = document.createElement("button");
    const elo = (x) => (x ? " (" + x + ")" : "");
    b.type = "button";
    b.textContent = g.white + elo(g.white_elo) + " – " + g.black + elo(g.black_elo) + "   " + g.result + "   " + g.date;
    b.title = g.event;
    b.addEventListener("click", async () => {
      try {
        const text = await api("GET", "/v1/versions/" + encodeURIComponent(g.version) + "/pgn");
        $("pgn").textContent = text;
        $("pgn").hidden = false;
      } catch (err) { showError(err); }
    });
    li.append(b);
    list.append(li);
  }
  if (!e.top_games.length) {
    const li = document.createElement("li");
    li.textContent = "Aucune partie.";
    list.append(li);
  }
}

function showError(err) {
  $("error").textContent = err.message;
  $("error").hidden = false;
}

async function load() {
  const here = path[path.length - 1];
  drawBoard(here.fen);
  $("fen").value = here.fen;
  $("line").textContent = lineText();
  $("error").hidden = true;
  const ask = (pending = {});
  try {
    const e = await api("POST", "/v1/explore", { fen: here.fen, limit: 10 });
    if (ask !== pending) return; // a later click won
    const side = e.to_move === "white" ? "aux Blancs" : "aux Noirs";
    $("summary").textContent = fmt(e.games) + " partie(s) passent par cette position ; trait " + side + "."
      + (num(e.ended) ? " " + fmt(e.ended) + " s'y terminent." : "");
    showMoves(e);
    showGames(e);
  } catch (err) {
    if (ask === pending) showError(err);
  }
}

async function describe() {
  try {
    const c = await api("GET", "/v1/content");
    const dates = c.first_date && c.last_date ? ", du " + c.first_date + " au " + c.last_date : "";
    $("base").textContent = "Base : " + fmt(c.games) + " parties" + dates + ".";
  } catch (_) { /* the explorer says the error */ }
}

$("back").addEventListener("click", () => { if (path.length > 1) { path.pop(); load(); } });
$("start").addEventListener("click", () => { path = [path[0]]; load(); });
$("flip").addEventListener("click", () => { flipped = !flipped; drawBoard(path[path.length - 1].fen); });
document.addEventListener("keydown", (ev) => {
  if (ev.key === "ArrowLeft" && document.activeElement?.tagName !== "INPUT") $("back").click();
});
$("fen-form").addEventListener("submit", (ev) => {
  ev.preventDefault();
  const fen = $("fen").value.trim();
  if (fen) { path = [{ fen, san: null }]; load(); }
});
$("token-form").addEventListener("submit", (ev) => {
  ev.preventDefault();
  token = $("token").value.trim();
  sessionStorage.setItem("gpv-token", token);
  $("token-box").hidden = true;
  describe();
  load();
});

describe();
load();
