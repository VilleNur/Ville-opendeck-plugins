// What the two settings pages share: the socket, saving, the search for a town,
// links, and the settings that are the same on both.

// Which forecast risks count. The numbers are read by weather/src/risks.rs.
document.getElementById("riskRules").innerHTML = `
	<div class="row"><label for="riskHours">Risks ahead</label><select data-option id="riskHours" data-default="6"><option value="3">3 hours</option><option value="6">6 hours</option><option value="12">12 hours</option><option value="24">24 hours</option></select></div>
	<div class="row"><label>Weather</label><div>
		<label class="inline"><input data-option type="checkbox" id="riskThunder" data-default="on" /> Thunder</label>
		<label class="inline"><input data-option type="checkbox" id="riskRain" data-default="on" /> Heavy rain</label>
		<label class="inline"><input data-option type="checkbox" id="riskSnow" data-default="on" /> Heavy snow</label>
		<label class="inline"><input data-option type="checkbox" id="riskIce" data-default="on" /> Freezing rain</label>
	</div></div>
	<div class="row"><label for="riskGust">High gusts</label><select data-option id="riskGust" data-default="20"><option value="off">Off</option><option value="12">From 12 m/s · 43 km/h</option><option value="15">From 15 m/s · 54 km/h</option><option value="20">From 20 m/s · 72 km/h</option><option value="25">From 25 m/s · 90 km/h</option></select></div>
	<div class="row"><label for="riskHeat">Heat</label><select data-option id="riskHeat" data-default="30"><option value="off">Off</option><option value="25">From 25 °C · 77 °F</option><option value="27">From 27 °C · 81 °F</option><option value="30">From 30 °C · 86 °F</option><option value="35">From 35 °C · 95 °F</option></select></div>
	<div class="row"><label for="riskCold">Severe cold</label><select data-option id="riskCold" data-default="-20"><option value="off">Off</option><option value="-10">From −10 °C · 14 °F</option><option value="-15">From −15 °C · 5 °F</option><option value="-20">From −20 °C · −4 °F</option><option value="-25">From −25 °C · −13 °F</option><option value="-30">From −30 °C · −22 °F</option></select></div>
`;

document.getElementById("look").innerHTML = `
	<div class="row"><label for="accent">Key frame</label><select data-option id="accent"><option value="">None</option><option value="#6bdcca">Mint</option><option value="#60bfff">Sky</option><option value="#c2a2ff">Lilac</option><option value="#ffbf56">Amber</option><option value="#f4f7ff">White</option></select></div>
	<div class="row"><label for="font">Key text</label><select data-option id="font"><option value="">Original</option><option value="mono">Noto Sans Mono</option></select></div>`;

const $ = (id) => document.getElementById(id);

// The warnings the key shows now, in the words of whoever issued them. The texts
// come from the internet: only textContent, never innerHTML.
const LEVELS = ["", "Yellow", "Orange", "Red", "Violet"];
const STATES = {
	"no place": "Choose a place first.",
	"no source": "There is no official source for this country.",
	loading: "Loading…",
	offline: "The warnings can't be downloaded right now. Trying again soon.",
};
function showWarnings(box, w) {
	const add = (to, tag, text, name) => {
		const el = document.createElement(tag);
		if (text) el.textContent = text;
		if (name) el.className = name;
		to.appendChild(el);
		return el;
	};
	const time = (t) => new Date(t * 1000).toLocaleString("en-GB", { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
	// Those the user has opened stay open when the list is drawn again.
	const id = (x) => [x.event, x.area, x.start].join("|");
	const open = new Set([...box.querySelectorAll("details[open]")].map((d) => d.dataset.id));
	box.textContent = "";
	if (STATES[w.state]) add(box, "p", STATES[w.state], "muted");
	if (w.stale && w.list) add(box, "p", "The last download failed: these may be out of date.", "muted");
	if (w.state === "incomplete") add(box, "p", "A warning may be missing: one of them couldn't be read, or its area isn't known.", "muted");
	for (const x of w.list || []) {
		const item = add(box, "details", "", "warning level" + x.level);
		item.dataset.id = id(x);
		item.open = open.has(id(x));
		const head = add(item, "summary");
		add(head, "b", w.ownLevels ? x.event : (LEVELS[x.level] || "") + " · " + x.event);
		add(head, "span", x.end ? time(x.start) + " – " + time(x.end) : "From " + time(x.start) + " until further notice", "times");
		if (x.title) add(item, "p", x.title);
		if (x.text) add(item, "p", x.text, "words");
		else if (x.waiting) add(item, "p", "Loading the full text…", "muted");
		if (x.area && x.area !== x.title) add(item, "p", "Area: " + x.area, "muted area");
		add(item, "p", [x.sent ? "Issued " + time(x.sent) : "Time of issue not given", x.by && "by " + x.by].filter(Boolean).join(" "), "muted");
	}
	if (w.more) add(box, "p", "And " + w.more + " more on the official page.", "muted");
	if (w.state === "ok" && !w.list.length) add(box, "p", w.filtered ? "Only warnings below your lowest level." : w.hours ? "No warnings in the next " + (w.hours === 120 ? "5 days" : w.hours + " hours") + "." : "No warnings now.", "muted");
	if (w.ownLevels && w.list?.length) add(box, "p", "The colours are this plugin's own, from the severity each warning gives. The NWS doesn't use them.", "muted");
	if (w.source) {
		const p = add(box, "p", "Source: " + w.source, "muted source");
		// Always a website, never something that would run here.
		if (w.page?.startsWith("https://")) {
			p.append(" · ");
			add(p, "a", w.page.slice(8).replace(/\?.*/, "")).href = w.page;
		}
	}
}

// Links open in the browser, not in this small page.
document.addEventListener("click", (e) => {
	const a = e.target.closest("a[href]");
	if (!a) return;
	e.preventDefault();
	if (a.protocol === "https:") window.open(a.href, "_blank");
});

// Choices that no longer exist become the ones that do the same.
function update(settings) {
	if (settings.font === "sans") settings.font = "";
	if (settings.refresh === "5") settings.refresh = "10";
	return settings;
}

// `show` is called after every change, to update the rest of the page.
function openPage(port, uuid, registerEvent, actionInfo, show) {
	const a = JSON.parse(actionInfo), context = a.context;
	const page = { settings: update(a.payload.settings || {}), dial: a.payload.controller === "Encoder" };
	const ws = new WebSocket("ws://localhost:" + port);
	const options = document.querySelectorAll("[data-option]");

	page.save = () => ws.send(JSON.stringify({ event: "setSettings", context, payload: page.settings }));
	page.show = () => {
		for (const el of options) {
			const saved = page.settings[el.id];
			if (el.type === "checkbox") el.checked = saved ?? el.dataset.default === "on";
			else {
				el.value = saved ?? el.dataset.default ?? el.options[0].value;
				// One that is no longer in the list.
				if (el.selectedIndex < 0 && saved != null) { el.add(new Option(saved, saved)); el.value = saved; }
			}
		}
		for (const el of document.querySelectorAll("[data-on]")) el.hidden = page.dial !== (el.dataset.on === "dial");
		// On a dial the colour goes to the title, and the text is the strip's own.
		document.querySelector("label[for=accent]").textContent = page.dial ? "Title colour" : "Key frame";
		$("font").closest(".row").hidden = page.dial;
		show(page.settings, page);
	};
	page.change = () => { page.show(); page.save(); askSoon(300); };
	// The plugin keeps the warnings anyway, so asking for them costs nothing.
	let next = 0;
	const askSoon = (ms) => { clearTimeout(next); next = setTimeout(ask, ms); };
	const ask = () => {
		askSoon(60000);
		if ($("warnings").closest("[hidden]") || ws.readyState !== 1) return;
		ws.send(JSON.stringify({ event: "sendToPlugin", action: a.action, context, payload: { warnings: true } }));
	};
	for (const el of options) {
		el.addEventListener("change", () => { page.settings[el.id] = el.type === "checkbox" ? el.checked : el.value; page.change(); });
	}

	const searches = [];
	// A search field, its button and where the results go. `choose` takes the town.
	page.search = (input, button, results, choose) => {
		const one = { asked: "", timer: 0 }, list = $(results);
		const say = (text) => { list.innerHTML = '<span class="muted"></span>'; list.firstChild.textContent = text; };
		const start = () => {
			clearTimeout(one.timer);
			one.asked = $(input).value.trim();
			if (one.asked.length < 2) { say("Enter at least two letters."); return; }
			for (const other of searches) if (other !== one) other.asked = "";
			say("Searching…");
			ws.send(JSON.stringify({ event: "sendToPlugin", action: a.action, context, payload: { search: one.asked, lang: page.settings.lang } }));
			one.timer = setTimeout(() => say("No answer. Please try again."), 20000);
		};
		one.answer = (p) => {
			clearTimeout(one.timer);
			if (p.error || !p.places?.length) { say(p.error || "No places found."); return; }
			list.textContent = "";
			for (const c of p.places) {
				const b = document.createElement("button");
				b.type = "button";
				b.textContent = [c.name, c.detail].filter(Boolean).join(" · ");
				b.addEventListener("click", () => { list.textContent = ""; $(input).value = ""; one.asked = ""; choose(c); page.change(); });
				list.appendChild(b);
			}
		};
		$(button).addEventListener("click", start);
		$(input).addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); start(); } });
		searches.push(one);
	};

	ws.onmessage = (e) => {
		const msg = JSON.parse(e.data), p = msg.payload || {};
		if (msg.event === "didReceiveSettings") { page.settings = update(p.settings || {}); page.show(); askSoon(300); return; } // the plugin filled in the place
		if (msg.event !== "sendToPropertyInspector") return;
		if (p.warnings) {
			showWarnings($("warnings"), p.warnings);
			if (p.warnings.state === "loading") askSoon(2000);
			return;
		}
		// An older search may answer late.
		searches.find((s) => s.asked && s.asked === p.query)?.answer(p);
	};
	ws.onopen = () => { ws.send(JSON.stringify({ event: registerEvent, uuid })); ask(); };
	page.show();
	return page;
}
