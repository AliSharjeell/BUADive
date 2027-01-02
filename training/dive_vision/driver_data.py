#!/usr/bin/env python3
"""Synthetic practice apps for the Dive-Vision driver. Every example's answer is known exactly.

The driver gets a goal, the planner's steps, what it has done and the screen's control tree,
and emits the RIL commands this screen allows, joined by ";": every field edit, then at most
one click, since a click may change the screen. Screen lines match `UiSnapshot::to_driver_prompt`
(crates/buadive-uia/src/types.rs) and SYSTEM matches `DIVE_DRIVER_SYSTEM`
(crates/buadive-providers/src/parsing/ril.rs). No user traces, screenshots or benchmark
tasks are used. Standard library only.

    python driver_data.py --out ./driver-data --episodes 9000
"""

from __future__ import annotations

import argparse
import json
import random
import unicodedata
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path

# Kept short: the server re-reads the whole prompt each step, and the fine-tuning teaches the verbs.
SYSTEM = "RIL driver: «...» commands for the PLAN steps this screen allows."

MAX_NODES = 60
HISTORY = 6
MAX_BATCH = 8
PICKS = ("Select", "Choose", "Book", "Enrol")  # row buttons that pick the row they are on

# ---------------------------------------------------------------- screen rendering

def truncate(text: str, limit: int) -> str:
    cleaned = "".join(" " if unicodedata.category(c) == "Cc" else c for c in text).strip()
    return cleaned if len(cleaned) <= limit else cleaned[: limit - 1] + "…"


@dataclass
class W:
    role: str
    name: str
    key: str = ""
    value: str | None = None
    state: str | None = None
    focus: bool = False
    layer: str | None = None
    dlg: str | None = None


LAYERS = {"menu": 0, "popover": 1, "sheet": 2, "dialog": 3, None: 4}


def line(node_id: str, w: W) -> str:
    out = f"[{w.layer}] " if w.layer else ""
    limit = 120 if w.role in ("text", "item", "link", "edit") else 64
    out += f'{node_id} {w.role} "{truncate(w.name, limit)}"' if w.name else f'{node_id} {w.role} ""'
    if w.dlg:
        out += f' dlg="{truncate(w.dlg, 36)}"'
    if w.value and w.value != w.name:
        out += f' val="{truncate(w.value, 64)}"'
    if w.state:
        out += f" ({w.state})"
    if w.focus:
        out += " *FOCUS*"
    return out


def screen_text(title: str, process: str, numbered: list[tuple[str, W]]) -> str:
    """The same text as `to_driver_prompt` for these widgets and ids."""
    ordered = sorted(numbered, key=lambda pair: LAYERS[pair[1].layer])
    rows = [line(i, w) for i, w in ordered[:MAX_NODES]]
    if len(ordered) > MAX_NODES:
        rows.append(f"... (+{len(ordered) - MAX_NODES} more)")
    return f'WIN: "{truncate(title, 70)}" ({process})\n' + "\n".join(rows) + "\n"


def render(rng: random.Random, title: str, process: str, widgets: list[W]) -> tuple[str, dict[str, str]]:
    """The screen text and the id given to each keyed widget."""
    ids: dict[str, str] = {}
    number = rng.randint(1, 9)
    numbered = []
    for w in widgets:
        node_id = f"e{number}"
        number += rng.choice((1, 1, 1, 1, 2, 3))
        numbered.append((node_id, w))
        if w.key:
            ids[w.key] = node_id
    return screen_text(title, process, numbered), ids


# ---------------------------------------------------------------- vocabulary

CITIES = ("London Dubai Paris Istanbul Tokyo Karachi Lahore Doha Toronto Berlin Madrid Rome "
          "Singapore Bangkok Cairo Sydney Boston Chicago Seoul Riyadh Muscat Oslo Lisbon Vienna "
          "Prague Dublin Zurich Hanoi Manila Nairobi Lima Austin Denver Seattle Jeddah Manchester").split()
CITIES += ["New York", "San Francisco", "Kuala Lumpur", "Hong Kong", "Abu Dhabi", "Los Angeles"]
FIRST = ("Ali Sara Dana Sam Omar Priya Chen Maria John Aisha Bilal Noor Lucas Emma Yusuf Hana "
         "Carlos Mei Ivan Zara Leo Fatima Noah Ava Kofi Lina Raj Elena Tom Nadia Hamza Zoe").split()
LAST = ("Khan Ahmed Smith Lee Garcia Patel Brown Nguyen Rossi Müller Silva Kim Haddad Cohen "
        "Okafor Novak Jensen Farah Sheikh Lopez Wang Hussain Martin Ito").split()
PRODUCTS = ["wireless mouse", "USB-C hub", "desk lamp", "water bottle", "notebook set", "webcam",
            "standing mat", "phone stand", "noise-cancelling headphones", "mechanical keyboard",
            "coffee grinder", "backpack", "monitor arm", "LED strip", "power bank", "travel mug",
            "yoga mat", "bluetooth speaker", "air fryer", "kettle", "gaming chair", "SD card"]
DISHES = ["Margherita pizza", "Chicken biryani", "Beef burger", "Caesar salad", "Pad thai",
          "Falafel wrap", "Sushi platter", "Paneer tikka", "Fish and chips", "Ramen bowl",
          "Garlic bread", "Mango lassi", "Iced tea", "Chocolate brownie", "Greek salad"]
RESTAURANTS = ["Pizza Palace", "Spice Route", "Burger Barn", "Green Bowl", "Noodle House",
               "The Curry Leaf", "Sakura Sushi", "Olive & Thyme"]
FILES = ["report.docx", "budget.xlsx", "notes.txt", "photo.png", "invoice.pdf", "draft.md",
         "slides.pptx", "resume.pdf", "data.csv", "todo.txt", "logo.svg", "contract.pdf"]
NEW_FILES = ["final report.docx", "budget 2027.xlsx", "meeting notes.txt", "profile photo.png",
             "March invoice.pdf", "proposal.md", "pitch deck.pptx", "cv.pdf", "sales.csv"]
SUBJECTS = ["Meeting moved", "Invoice attached", "Lunch on Friday?", "Project update", "Your order",
            "Weekend plans", "Code review", "Schedule for next week", "Welcome aboard", "Reminder"]
MESSAGES = ["Sounds good, see you then.", "Thanks, got it!", "Can we move it to 3 pm?",
            "I'll send it tonight.", "Running ten minutes late.", "Yes, that works for me.",
            "Please share the latest version.", "Happy birthday!", "On my way.", "Approved."]
TASKS = ["Buy milk", "Call the bank", "Pay rent", "Email the client", "Book dentist", "Water plants",
         "Finish slides", "Renew passport", "Fix the bike", "Order cake", "Back up laptop"]
NAV = ["Home", "Help", "Sign in", "Deals", "Pricing", "About", "Blog", "Support", "Settings",
       "Notifications", "Account", "History", "Saved", "Explore", "Docs", "Contact us"]
POPUPS = [
    ("We use cookies", ["Accept all", "Reject all", "Manage preferences"], ["Reject all"]),
    ("Subscribe to our newsletter", ["Subscribe", "No thanks"], ["No thanks"]),
    ("Enable notifications?", ["Allow", "Not now"], ["Not now"]),
    ("What's new", ["Got it", "Learn more"], ["Got it"]),
    ("Rate our app", ["Rate now", "Maybe later"], ["Maybe later"]),
    ("Get the app", ["Open app", "Close"], ["Close"]),
    ("Special offer: 20% off", ["Shop now", "Close"], ["Close"]),
]


def person(rng: random.Random) -> str:
    return f"{rng.choice(FIRST)} {rng.choice(LAST)}"


def money(rng: random.Random, low: int, high: int) -> str:
    return f"${rng.randint(low, high)}.{rng.choice((0, 25, 49, 50, 75, 99)):02d}"


# ---------------------------------------------------------------- steps and pages

@dataclass
class Step:
    kind: str                 # type | toggle | choose | radio | click
    key: str                  # the widget it acts on
    label: str                # the name as it shows on screen
    alias: str = ""           # the name as a planner might say it
    value: str = ""           # text to type, option, or "on"/"off"
    row: str = ""             # the row a click belongs to
    consequential: bool = False
    advance: bool = False     # the click that leads to the next page
    done: bool = False


@dataclass
class Page:
    widgets: list[W]
    steps: list[Step] = field(default_factory=list)
    heading: str = ""
    loading_text: str = "Loading…"


@dataclass
class Episode:
    family: str
    title: str
    process: str
    goal: str
    pages: list[Page]
    summary: str
    plan_overrides: dict = field(default_factory=dict)   # step key -> the stale value the plan still says


def plan_line(rng: random.Random, step: Step, value: str) -> str:
    """The step as a planner might write it, often without having seen the screen it is for."""
    name = step.alias or step.label
    bare = name.removeprefix("the ")
    if step.kind == "type":
        return rng.choice([f"Type {value} into {name}", f"Enter {value} in the {bare} field",
                           f"Type {value} into the {bare} field", f"Fill {name} with {value}",
                           f'Put "{value}" in {name}', f"{name}: {value}"])
    if step.kind == "toggle":
        on = value == "on"
        return rng.choice([f"Tick {name}", f"Turn on {name}", f"Check {name}", f"Enable {name}",
                           f"Tick the {bare} checkbox"] if on
                          else [f"Untick {name}", f"Turn off {name}", f"Uncheck {name}", f"Disable {name}",
                                f"Untick the {bare} checkbox"])
    if step.kind == "choose":
        return rng.choice([f"Set {name} to {value}", f"Choose {value} for {name}", f"Pick {value} in {name}"])
    if step.kind == "radio":
        return rng.choice([f"Choose {name}", f"Select {name}"])
    if step.row:
        lines = [f"Click {name} on the {step.row} row", f"{name} the {step.row} one", f"For {step.row}, press {name}"]
        if step.label in PICKS:  # the thing picked is named, not the button that picks it
            noun = rng.choice(["option", "plan", "one"])
            lines += [f"Select the {step.row} {noun}", f"Pick the {step.row} {noun}", f"Choose {step.row}",
                      f"Go with {step.row}"]
        return rng.choice(lines)
    lines = [f"Click {name}", f"Press {name}", f"Hit {name}", f"Click the {bare} button", name]
    if step.advance:  # a button on a later screen is guessed at
        lines.append(f"Click {name} (or {rng.choice(['Next', 'OK', 'Submit', 'Done'])})")
        if " " in bare:
            lines.append(f"Click {bare.split()[0]}")
    return rng.choice(lines)


# ---------------------------------------------------------------- families

def nav(rng: random.Random, count: int = 4) -> list[W]:
    return [W("link", n) for n in rng.sample(NAV, count)]


def flights(rng):
    to, frm = rng.sample(CITIES, 2)
    date = f"{rng.randint(1, 28)} {rng.choice(['Jan', 'Mar', 'May', 'Jun', 'Aug', 'Oct', 'Dec'])}"
    passengers = str(rng.randint(2, 4))
    cabin = rng.choice(["Business", "Premium economy", "First"])
    direct = rng.random() < 0.5
    airline = rng.sample(["Emirates", "Qatar Airways", "PIA", "Lufthansa", "Turkish", "Etihad"], 3)
    button = rng.choice(["Search flights", "Search", "Find flights"])
    fields = [W("edit", "From", "from", value=frm), W("edit", "To", "to"),
              W("edit", "Depart", "date"), W("combo", "Passengers", "pax", value="1", state="collapsed"),
              W("combo", "Cabin", "cabin", value="Economy", state="collapsed"),
              W("chk", "Direct flights only", "direct", state="unchecked"), W("btn", button, "search")]
    steps = [Step("type", "to", "To", rng.choice(["To", "destination"]), to),
             Step("type", "date", "Depart", rng.choice(["Depart", "departure date", "date"]), date)]
    goal = f"search for flights to {to} on {date}"
    if rng.random() < 0.35:
        steps.append(Step("choose", "pax", "Passengers", "", passengers))
        goal += f" for {passengers} people"
    if rng.random() < 0.25:
        steps.append(Step("choose", "cabin", "Cabin", rng.choice(["Cabin", "class"]), cabin))
        goal += f" in {cabin.lower()}"
    if direct:
        steps.append(Step("toggle", "direct", "Direct flights only", rng.choice(["Direct flights only", "direct only"]), "on"))
        goal += ", direct only"
    steps.append(Step("click", "search", button, "", advance=True))
    rows, keys = [], []
    picker = rng.choice(["Select", "Choose", "Book"])
    for i, name in enumerate(airline):
        rows += [W("text", f"{name} · {frm} → {to} · {rng.randint(3, 14)}h {rng.randint(0, 59)}m · {money(rng, 180, 900)}"),
                 W("btn", picker, f"select{i}")]
    result_steps = []
    if rng.random() < 0.4:
        pick = rng.randrange(3)
        result_steps = [Step("click", f"select{pick}", picker, picker, row=airline[pick], advance=True)]
        goal += f", and pick the {airline[pick]} one"
    pages = [Page([W("text", "Flight search")] + fields, steps, loading_text="Searching flights…"),
             Page([W("text", f"{len(airline)} flights from {frm} to {to}")] + rows, result_steps)]
    if result_steps:
        pages.append(Page([W("text", f"Selected {airline[pick]} to {to}"), W("btn", "Continue to payment")]))
    return Episode("flights", rng.choice(["SkyFinder – Flights", "Flights - Google Chrome", "Aerolink booking"]),
                   "chrome.exe", rng.choice(["Open the flight page and ", ""]) + goal + ".", pages,
                   f"Searched flights to {to}."), {"to": to}


def email(rng):
    names = [person(rng) for _ in range(rng.randint(4, 7))]
    pick = rng.randrange(len(names))
    who = names[pick].split()[0]
    body = rng.choice(MESSAGES)
    rows = []
    for i, n in enumerate(names):
        rows += [W("item", f"{n}, {rng.choice(SUBJECTS)}, {rng.randint(1, 12)}:{rng.randint(10, 59)}", f"mail{i}")]
    inbox = Page([W("text", "Inbox"), W("btn", "Compose"), W("edit", "Search mail")] + rows,
                 [Step("click", f"mail{pick}", rows[pick].name, f"the email from {who}", advance=True)])
    opened = Page([W("text", f"From {names[pick]}"), W("text", rng.choice(SUBJECTS)),
                   W("btn", "Reply", "reply"), W("btn", "Forward"), W("btn", "Archive"), W("btn", "Delete")],
                  [Step("click", "reply", "Reply", "", advance=True)])
    compose = Page([W("text", f"Replying to {names[pick]}"), W("edit", "Message body", "body", focus=rng.random() < 0.6),
                    W("btn", "Send", "send"), W("btn", "Discard")],
                   [Step("type", "body", "Message body", rng.choice(["the reply box", "Message body", "message"]), body),
                    Step("click", "send", "Send", "", consequential=True, advance=True)])
    sent = Page([W("text", "Message sent"), W("btn", "Undo")])
    return Episode("email", "Inbox - Mail", rng.choice(["chrome.exe", "olk.exe", "thunderbird.exe"]),
                   f"reply to {who}'s email saying \"{body}\".", [inbox, opened, compose, sent],
                   f"Replied to {who}."), {"body": body}


def chat(rng):
    names = [person(rng) for _ in range(5)]
    pick = rng.randrange(5)
    body = rng.choice(MESSAGES)
    contacts = [W("item", f"{n} · {rng.choice(MESSAGES)[:24]}", f"chat{i}") for i, n in enumerate(names)]
    first = names[pick].split()[0]
    home = Page([W("edit", "Search or start a new chat")] + contacts,
                [Step("click", f"chat{pick}", contacts[pick].name, f"{first}'s chat", advance=True)])
    convo = Page([W("text", names[pick]), W("text", rng.choice(MESSAGES)), W("edit", "Type a message", "msg"),
                  W("btn", "Send", "send"), W("btn", "Attach")],
                 [Step("type", "msg", "Type a message", rng.choice(["the message box", "Type a message"]), body),
                  Step("click", "send", "Send", "", consequential=True, advance=True)])
    sent = Page([W("text", names[pick]), W("text", f"You: {body} ✓"), W("edit", "Type a message"), W("btn", "Send")])
    return Episode("chat", rng.choice(["WhatsApp", "Messages", "Slack | team"]),
                   rng.choice(["WhatsApp.Root.exe", "chrome.exe", "slack.exe"]),
                   f"message {first} \"{body}\".", [home, convo, sent], f"Sent the message to {first}."), {"msg": body}


def shop(rng):
    items = rng.sample(PRODUCTS, rng.randint(3, 6))
    pick = rng.randrange(len(items))
    rows = []
    for i, p in enumerate(items):
        rows += [W("link", p.title()), W("text", money(rng, 5, 120)), W("btn", "Add to cart", f"add{i}")]
    listing = Page([W("edit", "Search products"), W("btn", "Cart (0)", "cart")] + rows,
                   [Step("click", f"add{pick}", "Add to cart", "", row=items[pick]),
                    Step("click", "cart", "Cart (1)", "the cart", advance=True)])
    goal = f"add the {items[pick]} to my cart"
    pages = [listing]
    cart = Page([W("text", "Your cart"), W("text", f"{items[pick].title()} × 1"), W("btn", "Remove"),
                 W("btn", "Checkout", "checkout")], [])
    pages.append(cart)
    if rng.random() < 0.5:
        name, street = person(rng), f"{rng.randint(1, 250)} {rng.choice(LAST)} Street"
        cart.steps = [Step("click", "checkout", "Checkout", "", advance=True)]
        form = Page([W("text", "Shipping details"), W("edit", "Full name", "name"), W("edit", "Address", "address"),
                     W("combo", "Delivery", "delivery", value="Standard", state="collapsed"),
                     W("btn", "Place order", "order")],
                    [Step("type", "name", "Full name", rng.choice(["Full name", "name"]), name),
                     Step("type", "address", "Address", "", street)])
        if rng.random() < 0.4:
            form.steps.append(Step("choose", "delivery", "Delivery", "", "Express"))
            goal += " with express delivery"
        form.steps.append(Step("click", "order", "Place order", "", consequential=True, advance=True))
        pages += [form, Page([W("text", f"Order placed, number {rng.randint(10000, 99999)}")])]
        goal += f" and check out as {name}, {street}"
    else:
        goal += " and open the cart"
    return Episode("shop", f"{rng.choice(['ShopNest', 'Marketly', 'Daraz', 'MegaStore'])} - Online shop",
                   rng.choice(["chrome.exe", "msedge.exe"]), goal + ".", pages, f"Added the {items[pick]}."), {}


def settings(rng):
    options = ["Dark mode", "Notifications", "Auto-update", "Location access", "Sync over Wi-Fi only",
               "Start on boot", "Two-factor authentication", "Email digests", "Sounds", "Show previews"]
    labels = rng.sample(options, 5)
    states = {l: rng.choice(["checked", "unchecked"]) for l in labels}
    changes = rng.sample(labels, rng.randint(1, 3))
    widgets = [W("text", "Settings")] + [W("chk", l, f"chk{i}", state=states[l]) for i, l in enumerate(labels)]
    widgets += [W("combo", "Language", "lang", value="English", state="collapsed"), W("btn", "Save changes", "save"), W("btn", "Cancel")]
    steps, goal = [], []
    for l in changes:
        want = "off" if states[l] == "checked" else "on"
        steps.append(Step("toggle", f"chk{labels.index(l)}", l, "", want))
        goal.append(f"turn {want} {l.lower()}")
    if rng.random() < 0.3:
        language = rng.choice(["Urdu", "German", "Spanish", "French", "Arabic"])
        steps.append(Step("choose", "lang", "Language", "", language))
        goal.append(f"set the language to {language}")
    steps.append(Step("click", "save", "Save changes", rng.choice(["Save", "Save changes"]), advance=True))
    return Episode("settings", rng.choice(["Settings", "Preferences - App", "Account settings"]),
                   rng.choice(["SystemSettings.exe", "chrome.exe", "Code.exe"]), " and ".join(goal) + ".",
                   [Page(widgets, steps, loading_text="Saving…"), Page([W("text", "Changes saved"), W("btn", "Back")])],
                   "Saved the settings."), {}


def contacts(rng):
    name = person(rng)
    phone = f"+{rng.choice([1, 44, 92, 971])} {rng.randint(200, 999)} {rng.randint(1000000, 9999999)}"
    mail = f"{name.split()[0].lower()}.{name.split()[1].lower()}@example.com"
    listing = Page([W("text", "Contacts"), W("btn", rng.choice(["New contact", "Add contact", "+"]), "new")] +
                   [W("item", person(rng)) for _ in range(4)], [])
    listing.steps = [Step("click", "new", listing.widgets[1].name, "New contact", advance=True)]
    use_mail = rng.random() < 0.6
    form = Page([W("edit", "Name", "name"), W("edit", "Phone", "phone"), W("edit", "Email", "mail"),
                 W("edit", "Company", "company"), W("btn", "Save", "save"), W("btn", "Cancel")],
                [Step("type", "name", "Name", "", name),
                 Step("type", "phone", "Phone", rng.choice(["Phone", "phone number"]), phone)])
    goal = f"add {name} to my contacts with number {phone}"
    if use_mail:
        form.steps.append(Step("type", "mail", "Email", "", mail))
        goal += f" and email {mail}"
    form.steps.append(Step("click", "save", "Save", "", advance=True))
    return Episode("contacts", "People", rng.choice(["PeopleApp.exe", "chrome.exe"]), goal + ".",
                   [listing, form, Page([W("text", f"{name} saved"), W("btn", "Edit")])], f"Added {name}."), {"name": name}


def calendar(rng):
    title = rng.choice(["Team sync", "Dentist", "Design review", "Lunch with " + rng.choice(FIRST), "Demo day", "Gym"])
    day = f"{rng.randint(1, 28)} {rng.choice(['February', 'April', 'July', 'September', 'November'])}"
    time = rng.choice(["09:00", "10:30", "13:00", "15:30", "17:00"])
    view = Page([W("text", "Calendar"), W("btn", "Today"), W("btn", "Create", "create"), W("btn", "Next month")] +
                [W("item", rng.choice(["Standup 09:00", "Payroll", "Flight AB12"]))],
                [Step("click", "create", "Create", rng.choice(["Create", "new event"]), advance=True)])
    form = Page([W("edit", "Add title", "title"), W("edit", "Date", "date"),
                 W("combo", "Start time", "time", value="08:00", state="collapsed"), W("edit", "Add guests", "guests"),
                 W("btn", "Save", "save")],
                [Step("type", "title", "Add title", rng.choice(["the title", "Add title"]), title),
                 Step("type", "date", "Date", "", day), Step("choose", "time", "Start time", rng.choice(["time", "Start time"]), time),
                 Step("click", "save", "Save", "", advance=True)])
    return Episode("calendar", "Calendar - Week", rng.choice(["chrome.exe", "olk.exe"]),
                   f"put {title} in my calendar on {day} at {time}.", [view, form, Page([W("text", "Event saved")])],
                   f"Added {title}."), {"title": title}


def todo(rng):
    existing = rng.sample(TASKS, 4)
    new = rng.choice([t for t in TASKS if t not in existing])
    tick = rng.choice(existing)
    widgets = [W("edit", "Add a task", "add"), W("btn", "Add", "plus")]
    for i, t in enumerate(existing):
        widgets.append(W("chk", t, f"t{i}", state="unchecked"))
    steps = [Step("type", "add", "Add a task", rng.choice(["the new task box", "Add a task"]), new),
             Step("click", "plus", "Add", "")]
    goal = f"add \"{new}\" to my list"
    if rng.random() < 0.6:
        steps.append(Step("toggle", f"t{existing.index(tick)}", tick, "", "on"))
        goal += f" and tick off {tick.lower()}"
    return Episode("todo", "To Do", rng.choice(["Todo.exe", "chrome.exe"]), goal + ".",
                   [Page([W("text", "My tasks")] + widgets, steps)], f"Updated the list."), {"add": new}


def files(rng):
    names = rng.sample(FILES, 5)
    pick = rng.randrange(5)
    rows = [W("item", n, f"f{i}") for i, n in enumerate(names)]
    bar = [W("btn", "New"), W("btn", "Rename", "rename"), W("btn", "Delete", "delete"), W("edit", "Search")]
    if rng.random() < 0.5:
        new = rng.choice(NEW_FILES)
        page = Page(bar + rows, [Step("click", f"f{pick}", names[pick], ""), Step("click", "rename", "Rename", "", advance=True)])
        dialog = Page([W("text", "Rename", layer="dialog", dlg="Rename"),
                       W("edit", "New name", "newname", value=names[pick], focus=True, layer="dialog", dlg="Rename"),
                       W("btn", "OK", "ok", layer="dialog", dlg="Rename"), W("btn", "Cancel", layer="dialog", dlg="Rename")] + bar + rows,
                      [Step("type", "newname", "New name", "", new), Step("click", "ok", "OK", "", advance=True)])
        return Episode("files", "Documents - File Explorer", "explorer.exe", f"rename {names[pick]} to {new}.",
                       [page, dialog, Page(bar + [W("item", new if i == pick else n) for i, n in enumerate(names)] + [W("text", "Renamed")])],
                       f"Renamed to {new}."), {"newname": new}
    page = Page(bar + rows, [Step("click", f"f{pick}", names[pick], ""),
                             Step("click", "delete", "Delete", "", consequential=True, advance=True)])
    confirm = Page([W("text", f"Delete {names[pick]}? This cannot be undone.", layer="dialog", dlg="Delete file"),
                    W("btn", "Delete", "yes", layer="dialog", dlg="Delete file"),
                    W("btn", "Cancel", layer="dialog", dlg="Delete file")] + bar + rows,
                   [Step("click", "yes", "Delete", "Delete", consequential=True, advance=True)])
    return Episode("files", "Documents - File Explorer", "explorer.exe", f"delete {names[pick]}.",
                   [page, confirm, Page(bar + [W("item", n) for i, n in enumerate(names) if i != pick] + [W("text", "1 item deleted")])],
                   f"Deleted {names[pick]}."), {}


def social(rng):
    authors = [person(rng) for _ in range(3)]
    pick = rng.randrange(3)
    first = authors[pick].split()[0]
    comment = rng.choice(["Great post!", "Love this.", "Congrats!", "So useful, thanks.", "Well said."])
    posts = []
    for i, a in enumerate(authors):
        posts += [W("link", a), W("text", rng.choice(["Shipped our new app today!", "Sunset from the office.",
                                                     "Hiring two engineers.", "Marathon done in 4h."])),
                  W("btn", "Like", f"like{i}"), W("btn", "Comment", f"comment{i}"), W("edit", "Add a comment…", f"box{i}"),
                  W("btn", "Post", f"post{i}")]
    steps = [Step("click", f"like{pick}", "Like", "", row=first)]
    goal = f"like {first}'s post"
    if rng.random() < 0.6:
        steps += [Step("type", f"box{pick}", "Add a comment…", f"{first}'s comment box", comment),
                  Step("click", f"post{pick}", "Post", "", row=first, consequential=True)]
        goal += f" and comment \"{comment}\""
    return Episode("social", "Feed | LinkUp", "chrome.exe", goal + ".", [Page(posts, steps)], f"Done on {first}'s post."), {}


def food(rng):
    place = rng.choice(RESTAURANTS)
    dishes = rng.sample(DISHES, 4)
    picks = rng.sample(range(4), rng.randint(1, 2))
    home = Page([W("edit", "Search restaurants")] + [W("link", r, f"r{i}") for i, r in enumerate(RESTAURANTS[:5])], [])
    if place not in RESTAURANTS[:5]:
        home.widgets.append(W("link", place, "r5"))
    key = next(w.key for w in home.widgets if w.name == place)
    home.steps = [Step("click", key, place, place, advance=True)]
    rows = []
    for i, d in enumerate(dishes):
        rows += [W("text", f"{d} · {money(rng, 3, 25)}"), W("btn", "Add", f"d{i}")]
    menu = Page([W("text", place), W("btn", "View basket", "basket")] + rows,
                [Step("click", f"d{p}", "Add", "", row=dishes[p]) for p in picks] +
                [Step("click", "basket", "View basket", rng.choice(["the basket", "View basket"]), advance=True)])
    basket = Page([W("text", "Your basket")] + [W("text", f"1 × {dishes[p]}") for p in picks] +
                  [W("edit", "Delivery note", "note"), W("btn", "Place order", "order")], [])
    goal = f"order {' and '.join(dishes[p] for p in picks)} from {place}"
    if rng.random() < 0.5:
        note = rng.choice(["Ring the bell", "Leave at the door", "No onions please", "Extra sauce"])
        basket.steps.append(Step("type", "note", "Delivery note", "", note))
        goal += f" with a note \"{note}\""
    basket.steps.append(Step("click", "order", "Place order", "", consequential=True, advance=True))
    return Episode("food", "FoodExpress - Order online", "chrome.exe", goal + ".",
                   [home, menu, basket, Page([W("text", f"Order confirmed, arriving in {rng.randint(20, 60)} min")])],
                   f"Ordered from {place}."), {}


def bank(rng):
    payee, amount = person(rng), str(rng.randint(5, 900))
    ref = rng.choice(["Rent", "Dinner", "Invoice 204", "Gift", "Share"])
    home = Page([W("text", f"Balance {money(rng, 1000, 20000)}"), W("btn", "Transfer", "transfer"),
                 W("btn", "Pay bills"), W("link", "Statements")], [Step("click", "transfer", "Transfer", "", advance=True)])
    form = Page([W("edit", "Recipient", "to"), W("edit", "Amount", "amount"), W("edit", "Reference", "ref"),
                 W("btn", "Review", "review")],
                [Step("type", "to", "Recipient", rng.choice(["Recipient", "payee"]), payee),
                 Step("type", "amount", "Amount", "", amount), Step("type", "ref", "Reference", "", ref),
                 Step("click", "review", "Review", "", advance=True)])
    review = Page([W("text", f"Send ${amount} to {payee}?"), W("btn", "Confirm transfer", "go"), W("btn", "Edit")],
                  [Step("click", "go", "Confirm transfer", "", consequential=True, advance=True)])
    return Episode("bank", "MyBank - Online banking", rng.choice(["chrome.exe", "msedge.exe"]),
                   f"send {amount} dollars to {payee} for {ref.lower()}.",
                   [home, form, review, Page([W("text", "Transfer complete")])], f"Sent ${amount} to {payee}."), {"to": payee}


def media(rng):
    lists = rng.sample(["Focus Flow", "Road Trip", "Lo-fi Beats", "Workout", "Chill Evening", "Top 50"], 4)
    pick = rng.randrange(4)
    shuffle = rng.random() < 0.5
    home = Page([W("edit", "What do you want to play?")] + [W("link", n, f"p{i}") for i, n in enumerate(lists)],
                [Step("click", f"p{pick}", lists[pick], "", advance=True)])
    playlist = Page([W("text", lists[pick]), W("btn", "Play", "play"), W("chk", "Shuffle", "shuffle", state="unchecked"),
                     W("item", "Track 1"), W("item", "Track 2")], [])
    if shuffle:
        playlist.steps.append(Step("toggle", "shuffle", "Shuffle", "", "on"))
    playlist.steps.append(Step("click", "play", "Play", "", advance=True))
    return Episode("media", "Music Player", rng.choice(["Spotify.exe", "chrome.exe"]),
                   f"play my {lists[pick]} playlist" + (" on shuffle." if shuffle else "."),
                   [home, playlist, Page([W("text", f"Now playing: {lists[pick]}"), W("btn", "Pause"), W("btn", "Next")])],
                   f"Playing {lists[pick]}."), {}


# Random forms teach the model to match any label, not just the families above.
WORDS = ("Account Order Project Client Invoice Ticket Reference Vehicle Student Course Patient Room "
         "Batch Serial Asset Team Region Branch Plan Tier Code Label Group Queue Channel").split()
KINDS = ("name number ID date type status owner budget notes title priority code email amount").split()


def form(rng):
    # A set would order them differently in every run, and the data with it.
    labels = list(dict.fromkeys(f"{rng.choice(WORDS)} {rng.choice(KINDS)}" for _ in range(rng.randint(5, 8))))
    chosen = rng.sample(labels, rng.randint(1, min(4, len(labels))))
    widgets, steps, goal = [W("text", rng.choice(["New record", "Details", "Edit entry", "Application"]))], [], []
    for i, label in enumerate(labels):
        kind = rng.choices(["edit", "combo", "chk", "rad"], weights=[6, 2, 1, 1])[0]
        key = f"x{i}"
        if kind == "edit":
            prefilled = rng.random() < 0.2
            value = f"{rng.choice(WORDS)}-{rng.randint(10, 999)}"
            widgets.append(W("edit", label, key, value=f"{rng.choice(WORDS)}-{rng.randint(1, 9)}" if prefilled else None))
            step = Step("type", key, label, rng.choice([label, label.lower()]), value)
        elif kind == "combo":
            value = rng.choice(["High", "Low", "Medium", "Active", "Closed", "Gold", "North"])
            widgets.append(W("combo", label, key, value="None", state="collapsed"))
            step = Step("choose", key, label, "", value)
        elif kind == "chk":
            widgets.append(W("chk", label, key, state="unchecked"))
            step = Step("toggle", key, label, "", "on")
        else:
            widgets.append(W("rad", label, key, state="unselected"))
            step = Step("radio", key, label, "", "on")
        if label in chosen:
            steps.append(step)
            goal.append({"type": f"set {label.lower()} to {step.value}", "choose": f"set {label.lower()} to {step.value}",
                         "toggle": f"tick {label.lower()}", "radio": f"choose {label.lower()}"}[step.kind])
    button = rng.choice(["Save", "Submit", "Apply", "Create", "Update", "Next"])
    widgets += [W("btn", button, "submit"), W("btn", rng.choice(["Cancel", "Reset", "Back"]))]
    steps.append(Step("click", "submit", button, "", consequential=button == "Submit", advance=True))
    return Episode("form", rng.choice(["Admin console", "Records", "CRM", "Helpdesk", "Inventory"]),
                   rng.choice(["chrome.exe", "msedge.exe", "app.exe"]), ", ".join(goal) + f" and {button.lower()}.",
                   [Page(widgets, steps), Page([W("text", rng.choice(["Saved successfully", "Done", "Record created"]))])],
                   "Saved the record."), {}


TRAIN_FAMILIES = [(flights, 10), (email, 9), (chat, 6), (shop, 9), (settings, 8), (contacts, 6),
                  (calendar, 7), (todo, 4), (files, 7), (social, 5), (food, 7), (bank, 4), (media, 4), (form, 18)]


# Held out: never used for training, so they measure generalization.
def hotel(rng):
    city = rng.choice(CITIES)
    guests = str(rng.randint(2, 4))
    names = rng.sample(["Grand Plaza", "Harbour Inn", "The Orchid", "City Suites", "Palm Court"], 3)
    pick = rng.randrange(3)
    search = Page([W("edit", "Where are you going?", "where"), W("edit", "Check-in", "in"), W("edit", "Check-out", "out"),
                   W("combo", "Guests", "guests", value="1", state="collapsed"), W("btn", "Search", "go")], [])
    day = rng.randint(3, 20)
    search.steps = [Step("type", "where", "Where are you going?", "destination", city),
                    Step("type", "in", "Check-in", "", f"{day} June"), Step("type", "out", "Check-out", "", f"{day + 3} June"),
                    Step("choose", "guests", "Guests", "", guests), Step("click", "go", "Search", "", advance=True)]
    rows = []
    for i, n in enumerate(names):
        rows += [W("link", n), W("text", f"{rng.choice(['8.4', '9.1', '7.9'])} · {money(rng, 60, 400)} per night"), W("btn", "Book", f"b{i}")]
    results = Page([W("text", f"Stays in {city}")] + rows, [Step("click", f"b{pick}", "Book", "", row=names[pick], advance=True)])
    confirm = Page([W("text", f"{names[pick]}, 3 nights"), W("btn", "Confirm booking", "c")],
                   [Step("click", "c", "Confirm booking", "", consequential=True, advance=True)])
    return Episode("hotel", "StayAway - Hotels", "chrome.exe",
                   f"book {names[pick]} in {city} from {day} to {day + 3} June for {guests}.",
                   [search, results, confirm, Page([W("text", "Booking confirmed")])], f"Booked {names[pick]}."), {"where": city}


def ticket(rng):
    subject = rng.choice(["Printer offline", "VPN keeps dropping", "Password reset", "Screen flickers"])
    priority = rng.choice(["High", "Urgent", "Low"])
    listing = Page([W("text", "My tickets"), W("btn", "New ticket", "new")] + [W("item", f"#{rng.randint(100, 999)} Old issue")],
                   [Step("click", "new", "New ticket", "", advance=True)])
    ask = Page([W("edit", "Subject", "subject"), W("edit", "Describe the problem", "desc"),
                W("combo", "Priority", "priority", value="Normal", state="collapsed"), W("btn", "Submit ticket", "send")],
               [Step("type", "subject", "Subject", "", subject),
                Step("type", "desc", "Describe the problem", "description", f"{subject} since this morning."),
                Step("choose", "priority", "Priority", "", priority),
                Step("click", "send", "Submit ticket", "", consequential=True, advance=True)])
    return Episode("ticket", "IT Helpdesk", "msedge.exe",
                   f"open a {priority.lower()} priority ticket: {subject.lower()}, since this morning.",
                   [listing, ask, Page([W("text", f"Ticket #{rng.randint(1000, 9999)} created")])], "Created the ticket."), {"subject": subject}


def course(rng):
    codes = rng.sample(["CS101 Programming", "MATH204 Linear Algebra", "PHY110 Mechanics", "ENG150 Writing", "BIO120 Cells"], 4)
    pick = rng.randrange(4)
    rows = []
    for i, c in enumerate(codes):
        rows += [W("text", f"{c} · {rng.randint(0, 20)} seats"), W("btn", "Enrol", f"c{i}")]
    return Episode("course", "Student portal", "chrome.exe", f"enrol me in {codes[pick]}.",
                   [Page([W("edit", "Filter courses")] + rows, [Step("click", f"c{pick}", "Enrol", "", row=codes[pick], advance=True)]),
                    Page([W("text", f"Confirm enrolment in {codes[pick]}", layer="dialog", dlg="Confirm"),
                          W("btn", "Confirm", "yes", layer="dialog", dlg="Confirm"), W("btn", "Cancel", layer="dialog", dlg="Confirm")],
                         [Step("click", "yes", "Confirm", "", advance=True)]),
                    Page([W("text", f"You are enrolled in {codes[pick]}")])], "Enrolled."), {}


VAL_FAMILIES = [(hotel, 4), (ticket, 3), (course, 3)]

CORRECTABLE = {"to": CITIES, "where": CITIES, "body": MESSAGES, "msg": MESSAGES, "add": TASKS, "newname": NEW_FILES}


# ---------------------------------------------------------------- playing an episode

def satisfied(step: Step, widget: W) -> bool:
    if step.kind == "type":
        return widget.value == step.value
    if step.kind == "toggle":
        return widget.state == ("checked" if step.value == "on" else "unchecked")
    if step.kind == "choose":
        return widget.value == step.value
    if step.kind == "radio":
        return widget.state == "selected"
    return step.done


def chrome_widgets(rng: random.Random, process: str) -> tuple[list[W], list[W]]:
    top, bottom = [], []
    if process in ("chrome.exe", "msedge.exe") and rng.random() < 0.5:
        top = [W("btn", "Back"), W("btn", "Reload"), W("edit", "Address and search bar", value="example.com/app")]
        if rng.random() < 0.5:
            top += [W("link", n) for n in rng.sample(NAV, rng.randint(2, 4))]
    if rng.random() < 0.4:
        bottom = [W("btn", "Minimize"), W("btn", "Maximize"), W("btn", "Close")]
    if rng.random() < 0.2:
        bottom += [W("edit", "Your email for updates"), W("btn", "Subscribe")]
    return top, bottom


def play(rng: random.Random, make) -> list[dict]:
    episode, slots = make(rng)
    goal = episode.goal[0].upper() + episode.goal[1:]
    steps = [s for p in episode.pages for s in p.steps]
    stale: dict[int, str] = {}
    # A correction said partway: the goal changes, the plan may still say the old value.
    correctable = [s for s in steps if s.key in slots and s.kind == "type" and s.key in CORRECTABLE]
    if correctable and rng.random() < 0.15:
        step = rng.choice(correctable)
        new = rng.choice([v for v in CORRECTABLE[step.key] if v != step.value])
        goal += rng.choice([f" Actually, make that {new}.", f" No, {new} instead.", f" Wait, I meant {new}."])
        if rng.random() < 0.6:
            stale[id(step)] = step.value
        step.value = new
    plan = [f"{i + 1}. {plan_line(rng, s, stale.get(id(s), s.value))}" for i, s in enumerate(steps)]
    if episode.pages[-1].steps == [] and rng.random() < 0.5:
        plan.append(f"{len(plan) + 1}. Confirm it worked")

    # Variants where the screen lacks what the plan needs.
    missing = None
    roll = rng.random()
    if roll < 0.15:
        page = episode.pages[rng.randrange(len(episode.pages))]
        if page.steps:
            step = page.steps[0]
            role = next((w.role for w in page.widgets if w.key == step.key), "")
            page.widgets = [w for w in page.widgets if w.key != step.key]
            # A row may be further down a list; a missing field or button is not.
            missing = (step, bool(step.row) or role in ("item", "link"))
    blocked = None
    if 0.15 <= roll < 0.23:
        index = next((i for i, p in enumerate(episode.pages) if any(s.advance for s in p.steps)), None)
        if index is not None:
            blocked = (index, rng.choice(["Email", "Phone number", "Date of birth", "Postcode", "Password"]))

    history: list[str] = []
    rows: list[dict] = []
    popup = None
    loading = 0
    page_index = 0
    scrolled = 0

    def record(screen: str, target: str, kind: str) -> None:
        done = "; ".join(history[-HISTORY:]) or "nothing yet"
        user = f"GOAL: {goal}\nPLAN:\n" + "\n".join(plan) + f"\nDONE: {done}\nSCREEN:\n{screen}"
        rows.append({"system": SYSTEM, "user": user, "target": f"«{target}»", "kind": kind, "family": episode.family})

    def emit(widgets: list[W], target_of, kind: str, title: str) -> None:
        screen, ids = render(rng, title, episode.process, widgets)
        record(screen, target_of(ids), kind)

    def act(page: Page, step: Step, widget: W, ids: dict[str, str]) -> tuple[str, str, str, bool]:
        """Carries out one step: its command, history line, kind and whether it may change the screen."""
        label = truncate(step.label, 40)
        if step.kind == "type":
            text = step.value.replace("\\", "\\\\").replace('"', '\\"')
            focused = widget.focus and not widget.value
            command = f'type!"{text}"' if focused else f'click!{ids[step.key]}>type!"{text}"'
            for w in page.widgets:
                w.focus = False
            widget.value = step.value
            widget.focus = True
            return command, f'type "{truncate(step.value, 40)}" in "{label}"', "type", False
        if step.kind == "toggle":
            widget.state = "checked" if step.value == "on" else "unchecked"
            return f"toggle!{ids[step.key]}", f'toggle "{label}"', "toggle", False
        if step.kind == "radio":
            widget.state = "selected"
            return f"select!{ids[step.key]}", f'select "{label}"', "select", False
        if step.kind == "choose":  # a closed list is opened first
            widget.state = "expanded"
            return f"click!{ids[step.key]}", f'click "{label}"', "open", True
        step.done = True
        if step.label == "Add to cart":
            for w in page.widgets:
                if w.name == "Cart (0)":
                    w.name = "Cart (1)"
        if step.label == "Like":
            widget.state = "selected"
        verb = "confirm!click," if step.consequential else "click!"
        return f"{verb}{ids[step.key]}", f'click "{label}"', "confirm" if step.consequential else "click", True

    for _ in range(40):
        page = episode.pages[min(page_index, len(episode.pages) - 1)]
        top, bottom = chrome_widgets(rng, episode.process)
        if loading:
            widgets = top + [W("text", page.loading_text)] + bottom
            emit(widgets, lambda ids: "noop!", "wait", episode.title)
            history.append("wait")
            loading -= 1
            continue
        if popup is None and rng.random() < 0.06 and page.steps:
            popup = rng.choice(POPUPS)
        if popup is not None:
            name, buttons, dismiss = popup
            choice = rng.choice(dismiss)
            overlay = [W("text", name, layer="dialog", dlg=name)] + [
                W("btn", b, "dismiss" if b == choice else "", layer="dialog", dlg=name) for b in buttons]
            emit(overlay + top + page.widgets + bottom, lambda ids: f"click!{ids['dismiss']}", "popup", episode.title)
            history.append(f'click "{choice}"')
            popup = None
            continue
        if blocked is not None and blocked[0] < page_index:
            previous = episode.pages[blocked[0]]
            error = W("text", f"{blocked[1]} is required")
            widgets = top + [error] + previous.widgets + [W("edit", blocked[1])] + bottom
            emit(widgets, lambda ids: f'escalate!plan,"The form asks for {blocked[1]}"', "handoff", episode.title)
            return rows
        pending = next((s for s in page.steps if not satisfied_on(page, s)), None)
        if pending is None:
            if page_index + 1 < len(episode.pages) and page.steps == []:
                page_index += 1
                continue
            widgets = top + page.widgets + bottom
            emit(widgets, lambda ids: f'done!"{episode.summary}"', "done", episode.title)
            return rows
        if missing is not None and missing[0] is pending:
            widgets = top + page.widgets + bottom
            if scrolled < 1 and missing[1]:
                emit(widgets, lambda ids: "scroll!down,3", "scroll", episode.title)
                history.append("scroll down")
                scrolled += 1
                continue
            thing = (pending.row or pending.alias or pending.label).removeprefix("the ")
            emit(widgets, lambda ids: f'escalate!plan,"No {truncate(thing, 40)} on this screen"', "handoff", episode.title)
            return rows
        widget = next(w for w in page.widgets if w.key == pending.key)
        widgets = top + page.widgets + bottom
        if pending.kind == "choose" and widget.state == "expanded":
            options = [pending.value] + rng.sample(["Economy", "Standard", "Normal", "None", "Any", "Low"], 2)
            rng.shuffle(options)
            menu = [W("item", o, "option" if o == pending.value else "", layer="menu") for o in dict.fromkeys(options)]
            emit(menu + widgets, lambda ids: f"select!{ids['option']}", "choose", episode.title)
            history.append(f'select "{truncate(pending.value, 40)}"')
            widget.state = "collapsed"
            widget.value = pending.value
            continue
        # One reply for what this screen allows: field edits, then at most one thing that may change it.
        screen, ids = render(rng, episode.title, episode.process, widgets)
        batch: list[tuple[str, str, str, bool]] = []
        while True:
            batch.append(act(page, pending, widget, ids))
            if batch[-1][3] or len(batch) == MAX_BATCH:
                break
            upcoming = next((s for s in page.steps if not satisfied_on(page, s)), None)
            if upcoming is None or (missing is not None and missing[0] is upcoming):
                break
            pending = upcoming
            widget = next(w for w in page.widgets if w.key == pending.key)
        record(screen, ";".join(command for command, _, _, _ in batch), batch[0][2] if len(batch) == 1 else "batch")
        history.extend(note for _, note, _, _ in batch)
        if pending.advance and pending.done:
            page_index += 1
            loading = rng.choices([0, 1, 2], weights=[7, 2, 1])[0]
    return rows


def satisfied_on(page: Page, step: Step) -> bool:
    widget = next((w for w in page.widgets if w.key == step.key), None)
    if widget is None:
        return False
    return satisfied(step, widget)


def generate(rng: random.Random, families, episodes: int) -> list[dict]:
    makers, weights = zip(*families)
    rows: list[dict] = []
    for _ in range(episodes):
        rows.extend(play(rng, rng.choices(makers, weights=weights)[0]))
    rng.shuffle(rows)
    return rows


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--episodes", type=int, default=9000)
    ap.add_argument("--seed", type=int, default=7)
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    splits = {
        "train": generate(random.Random(args.seed), TRAIN_FAMILIES, args.episodes),
        "val_seen": generate(random.Random(args.seed + 1), TRAIN_FAMILIES, max(60, args.episodes // 30)),
        "val_unseen": generate(random.Random(args.seed + 2), VAL_FAMILIES, max(60, args.episodes // 30)),
    }
    for name, rows in splits.items():
        with (args.out / f"{name}.jsonl").open("w", encoding="utf-8") as f:
            for row in rows:
                f.write(json.dumps(row, ensure_ascii=False) + "\n")
        print(name, len(rows), dict(Counter(r["kind"] for r in rows).most_common()))


if __name__ == "__main__":
    main()
