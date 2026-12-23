# Changelog

## 0.1.96 (2026-12-23)

- The line on tokens read anew shows only when none were cached, once a
  call, and names the break: "none were cached after a 200 min break".
  Before, it also showed when part of the session was cached. A new
  session no longer gets the line.
- Cost: nothing while idle. One read of the transcript's end per line.

## 0.1.95 (2026-12-22)

- While Claude Code compacts a long session, the bar says "compacting"
  with its clock, and the log says how it went ("compacted 261k tokens
  to 99k in 3:16"). Before, the bar said "asking Anthropic" for minutes,
  so a compaction looked like a hang and was stopped just before it ended.
- When Anthropic has not started after a minute, the log says what may
  hold it up: the tokens to read, how long since the last answer (the
  cache lasts an hour), and Anthropic's status page.
- A call where Anthropic read more than 50k tokens anew gets a log line.
- Cost: nothing while idle. One status page call and one read of the
  transcript's end, only when a start takes over a minute.

## 0.1.94 (2026-12-19)

- On SlopOS the end of a long background job woke nobody. deck stops an idle
  Claude with SIGSTOP unless it runs a command of its own, and it could not
  see the command there: SlopOS cannot list `/proc/PID/task`.
- deck now reads the first thread's `children` file when the folder cannot be
  listed. On Linux nothing changes.

## 0.1.93 (2026-12-17)

- The end of a background task is one short line again. A task with no
  description is named by its whole command, and the lines of a script
  showed in both panes as if they were prompts. deck now shows the
  first line, cut at 60 characters.

## 0.1.92 (2026-12-15)

- A turn that Anthropic refuses, or that ends on an error, now says why.
  Before, deck showed only "✗ stopped" when Anthropic's safety filter
  blocked an answer, as if the user had pressed Esc. Esc still reads
  "✗ stopped". No new work while idle.

## 0.1.91 (2026-12-13)

- The log says under each prompt that it went to Anthropic ("· sent to
  Anthropic"), and turns the line green once Anthropic takes it ("✓
  Anthropic has it (1.4 s)"), with the seconds since Enter. A line that
  stays amber means Anthropic never started on the prompt. No new work
  while idle; one more stream line read per call to the model.

## 0.1.90 (2026-12-13)

- The bar says where a turn is, from the moment you press Enter:
  "sending", "asking Anthropic", then "thinking", "writing" or the tool,
  each with its own clock. A failed call to Anthropic turns the bar red
  and adds a log line ("⚠ Anthropic: no connection, try 2 of 10"). Before,
  the bar said "thinking" at once, so a dead network looked like a long
  think. Claude Code now streams its answer to deck; deck reads the start
  of each block and drops the rest unparsed. Cost: a few wakes per call
  to the model while a turn runs, none while idle.

## 0.1.89 (2026-12-11)

- A phone message no longer comes twice. Syncthing first writes each
  file as a hidden temp file; deck woke on it, took it as a message and
  deleted it, so Syncthing fetched the file again. deck now skips dot
  files and wakes only for a real one. 35 messages came twice since
  August, 29 of them in gluon's pane.

## 0.1.88 (2026-12-10)

- At the prompt with an open ETA, the top bar says "● ETA 16:30", not
  "● 16:30": a time alone did not say what it was.

## 0.1.87 (2026-12-04)

- A reopened session shows its last 30 turns, up from ten: about a day
  in gluon's pane, where ten reached back 11 hours. It reads once, at
  start: 142 ms on gluon's transcripts.
- A prompt that starts with gluon's on-screen block (the sweep, a tab
  switch) shows again when the session is reopened, without the block.
  Before, the whole turn was left out, the sweep's answer with it.

## 0.1.86 (2026-12-04)

- Under gluon, a session with fewer than ten turns of its own shows the
  last turns of the sessions before it in the same folder. gluon starts a
  fresh session each morning, and PgUp found nothing of the day before.
  It reads once, at start (39 ms on gluon's 197 MB transcript).

## 0.1.85 (2026-12-03)

- A rebuilt deck restarts itself on the same session, as `deck <tag>`
  by hand would. It waits until no turn runs, Claude runs no command,
  and the prompt is empty. It looks when it sees the rebuild and when a
  turn ends, never on a timer. A key already typed is taken first, and
  stops the restart. The process keeps its pid, so the window stays.

## 0.1.84 (2026-11-29)

- An answer that a stop hook sent back no longer stays in the answer
  pane as raw markdown. It happened when a prompt sent with C-Enter was
  read inside the turn: the first answer counted as the reply to that
  prompt and stayed above the rewrite.

## 0.1.83 (2026-11-29)

- An idle wake that changed nothing no longer sends the cursor again.
  Under gluon that came every 10 s and woke the terminal and the X
  server for nothing.

## 0.1.82 (2026-11-29)

- An idle Claude is paused after 1 minute, not 10. Waiting for an answer
  it woke 54 times a second (about 23 mW) all those 10 minutes.

## 0.1.81 (2026-11-26)

- An MCP server no longer counts as work. Before, a session with one
  never paused when idle, and C-D always asked "still at work?".

## 0.1.80 (2026-11-23)

- The answers leave out the lines for ended background tasks; the tool log beside them keeps them.

## 0.1.79 (2026-11-23)

- The scroll marks over the answer are grey, not white.

## 0.1.78 (2026-11-23)

- The status line starts one space in from the left edge.

## 0.1.77 (2026-11-19)

- YOURS is now bold green and working is amber, in deck, fleet and the
  phone's fleet alike. Green means your turn, amber means wait, red
  means stuck.

## 0.1.76 (2026-11-19)

- The top bar uses fleet's words and colours for each state: working,
  YOURS, idle and off.

## 0.1.75 (2026-11-19)

- A background job that ended between turns made Claude start a turn
  that deck did not show, and deck could freeze Claude in the middle of
  it. deck now shows that turn and keeps Claude awake until it is over.

## 0.1.74 (2026-11-18)

- A `!` command sent with C-Enter that Claude got only after its turn
  ended stayed blue at the bottom for good. deck waited for Claude Code
  to echo it, and Claude Code echoes no turn that starts from a command.
  deck stayed "working", and every prompt after it piled up below the
  answers. Now that command starts the next turn at once, in its place.

## 0.1.73 (2026-11-17)

- The top bar shows a background task's words as far as the bar has
  room, with "…" where they are cut. They stopped at thirty letters
  before. The sidebar under gluon keeps the thirty.

## 0.1.72 (2026-11-16)

- Ctrl+Space empties the answer pane, to start afresh. Nothing is
  lost: the old answers sit just above the first row, and PgUp shows
  them. The next answer starts at the top of the pane.

## 0.1.71 (2026-11-16)

- A session at its prompt with an open ETA says so with the time alone:
  "● 16:30" where the top bar said "○ ready · ETA 16:30". It is not
  ready while work of its own runs. The time is red once it has passed.
  gluon's side list shows the time in place of READY.

## 0.1.70 (2026-11-16)

- Every answer ends with the time it came, in grey at the right: `11:42`,
  or `14 Nov 11:42` for an answer from another day. Deck reads the time
  from the session's transcript, so the answers of a reopened session
  have it too, and Claude writes nothing extra.

## 0.1.69 (2026-11-15)

- `//` as a prompt draws a grey line under the answers: the task above
  is done. Claude gets nothing, and the line is still there when deck
  opens the session again, until the next prompt.

## 0.1.68 (2026-11-14)

- The end of a background task shows as one grey line, as in
  "· bar test ended". It was a raw block of tags under the prompt.
- The background tasks in the top bar are orange, apart from the
  yellow of the ETA.

## 0.1.67 (2026-11-14)

- The background tasks show in deck's own top bar too. 0.1.66 wrote
  them only to the state lines gluon's sidebar shows.

## 0.1.66 (2026-11-14)

- The top bar names the background commands that still run, as in
  "1 bg: spare server", and so does the question C-D asks. Before, the
  bar said "ready" while C-D said Claude was still at work.
- deck no longer reads /proc on every key press, only on C-D.

## 0.1.65 (2026-11-13)

- An answer stays on screen when Claude answers again by itself. When
  an agent or a background task reports, Claude Code starts a turn with
  no prompt, and deck wrote that answer over the one before. Three
  agents reporting looked like one answer written three times. Such an
  answer now gets a place of its own under the earlier one.

## 0.1.64 (2026-11-13)

- `/login` signs in to Claude again. `claude -p` has no /login of
  its own, so deck hands the terminal to `claude auth login`, and the
  running session reads the new login when its old one is refused.

## 0.1.63 (2026-11-11)

- Prompts sent while Claude works leave the bottom of the left pane
  once read. Claude Code hands over several waiting prompts as one
  message, and deck then kept them all as unread, with every later
  answer written above them.

## 0.1.62 (2026-11-11)

- What Claude writes back to a prompt it reads inside a turn shows in
  the answer pane, under that prompt. It was one grey, cut line in the
  tool log.

## 0.1.61 (2026-11-10)

- C-V lists the open items of this session only, each in full.

## 0.1.60 (2026-11-10)

- C-V shows what every session waits for you to do or decide, as v
  does in fleet.

## 0.1.59 (2026-11-10)

- deck sits in its session's folder, so a new terminal opened from
  its window (tile's exec-here) starts in that folder.

## 0.1.58 (2026-11-10)

- A session started under a tag and closed before its first prompt
  opens again by its tag. It gave "No transcript" before.

## 0.1.57 (2026-11-10)

- The bottom row keeps a model picked with /model. Claude Code
  answers the pick with the old model's name, which put it back.

## 0.1.56 (2026-11-10)

- The bottom row shows a model picked with /model at once. It kept
  the old name until the next turn started.

## 0.1.55 (2026-11-10)

- /model offers Fable 5.2 (`claude-fable-5-2`) and Fable 5.1; Fable 5
  leaves the popup. Claude Code knows Fable 5.2 from 2.1.321.

## 0.1.54

- A link that runs on to a short row no longer stops deck at start.

## 0.1.53

- /model offers the version before the newest; /effort picks in a popup.

## 0.1.52 (2026-11-05)

- fleet's wake shows only the messages it brought, without the "Check
  fleet messages" line above them, live and when a session is opened
  again.
- Under gluon, the bottom row says "deck vX is old: rebuild gluon" once
  deck was built after the gluon that runs it. gluon 0.20.17 ran deck
  0.1.49 after 0.1.51 was out, and nothing said so.

## 0.1.51 (2026-11-05)

- When fleet wakes a session with "Check fleet messages", deck reads the
  mailbox itself and sends the messages as the prompt. Kimi skipped the
  same text when fleet's hook added it beside the prompt, and a
  compaction drops it there. A phone message with a ! line is left for
  the hook, which checks it against the session's open moves.

## 0.1.50 (2026-11-05)

- `deck --new <tag>` starts a new session in the current directory and
  writes its bookmark at once, so the session signs with that tag from
  its first turn. A tag another session has is refused. fleet's `+`
  starts new sessions this way.

## 0.1.49 (2026-11-05)

- Every URL in an answer is a link (OSC 8). A URL too long for one row,
  which the HyperList hook cuts over several rows, is one link: in glass
  0.3.105 the pointer on any of its rows underlines all of them, and a
  click opens the whole URL.

## 0.1.48 (2026-11-05)

- Under gluon, deck no longer says "deck is old: restart" after a
  rebuild, and makes no check for one. The binary is gluon's, so gluon
  marks its own version.

## 0.1.47 (2026-11-04)

- Under gluon's bridge look the top bar shows the ETA too, after
  "▸ Claude", not only the sidebar. No new reads: deck still takes the
  ETA once per answer.

## 0.1.46 (2026-11-03)

- The glass dims once the session is idle as fleet counts it
  (`idle_mins` in `~/.fleetrc`, 30 by default, after the turn ends),
  no longer the moment a turn ends. A session that has just answered
  (YOURS) stays bright. Cost: one more wake per turn, at that time.

## 0.1.45 (2026-11-03)

- The idle dim follows fleet's `i` (one session) and `I` (all) keys:
  deck reads the `dim` lines in `~/.fleetrc` when a turn ends.

## 0.1.44 (2026-11-02)

- When Claude goes idle, glass dims deck's window to half brightness
  until a key is pressed in it (`crust::style::dim_seq`, OSC 7702). It
  lifts when Claude works again. Off under gluon, which shows every tab
  in one glass.
## 0.1.43 (2026-11-02)

- Fix: under gluon's bridge look, a stray light-blue "─" stayed left of
  the prompt. 0.1.42 drew the line above the prompt in `set_side`, before
  gluon gave deck its new area; it is drawn in `set_focus` alone again.
## 0.1.42 (2026-11-01)

- Under gluon's bridge look, the line above the prompt is the light blue
  of the CLAUDE part while deck has the keys, in place of light green.
## 0.1.40 (2026-10-31)

- The Matrix decode: while `~/.deck/matrix` exists, a new answer comes
  up as green glyphs that settle into its letters in 0.9 s. Skipped
  while deck is out of sight.
## 0.1.39 (2026-10-31)

- Under gluon's bridge look, the session, model, context, week's limit
  and state go on the sidebar beside Claude (`set_side`, with the parts
  from `bridge::info`); the status line and the state in the top bar go.
- `bridge::info` drops the buttons that do not fit on a short screen.
## 0.1.38 (2026-10-31)

- Under gluon, a fleet message that landed while gluon was down is
  asked for at start, as one landing later would be.
## 0.1.37 (2026-10-31)

- Under gluon, the top bar leaves out the session's name, which the
  status line shows already.
## 0.1.36 (2026-10-31)

- The bridge look writes the top bar's text in black on the bar's
  orange, so the bar stays whole under it (red when deck is old).
  `bridge::on_bar` does this for gluon too.
## 0.1.35 (2026-10-31)

- The bridge look moves the top bar's state and the status line into
  the sidebar: the session, the model, the context, the week's limit,
  and below them what Claude is doing (working, the time, the tools,
  the step, the ETA). The top and bottom bars are whole again, with
  deck's version at the right of the top one. The status line command
  does not run in this look, which saves its forks after each turn.
## 0.1.34 (2026-10-31)

- The bridge look on deck's own screen: C-S-B draws an orange frame
  around the panes, in the style of a starship's screens, with the
  session, the model and the context on buttons in a sidebar. It needs
  glass or kitty, and it stays on for the next start while
  `~/.deck/bridge` exists. Under gluon, gluon draws its own.
- The drawing code for the look moved here from gluon, which now uses
  deck's. Off, it costs one stat() at start.
## 0.1.33 (2026-10-30)

- Under gluon, deck can start some columns in from the left, so gluon's
  Star Trek look keeps its sidebar beside the Claude pane.

## 0.1.32 (2026-10-30)

- `/model` alone opens a popup of models (opus, sonnet, haiku, fable,
  default), with the bar on the one in use. The pick goes to Claude Code
  as `/model <name>`, the same as typing it. No cost until it is used.

## 0.1.31 (2026-10-30)

- The quit popup and the key popup hide the cursor. Before, it sat as
  a block beside the popup, where the last character was drawn.

## 0.1.27 (2026-10-29)

- Under gluon, a fleet message for the session goes to Claude as it
  lands, whichever pane has the keys: deck sends "Check fleet messages"
  itself. Before, fleet typed that line into the window, and in gluon
  the keys went to the Mail tab or a box at Home. deck starts Claude
  with FLEET_SELF_WAKE=1, so fleet 0.3.74 types nothing there. While
  Claude works, the stop hook hands the message over at the end of the
  turn. Cost: one thread asleep in read() on two mailboxes; no wakeups
  while idle.

## 0.1.24 (2026-10-28)

- The top bar shows the session's open ETA, as fleet's ETA column does:
  "○ ready · ETA 16:30", and red once that time has passed. deck reads
  fleet's mark in ~/.fleet/eta/<session id> at the start and at the end
  of each turn: one small file read per turn, nothing while idle.

## 0.1.23 (2026-10-28)

- A message sent with C-Enter during a turn turns blue at once, since
  Claude has it; before, it stayed purple until Claude read it. Claude
  reads it only when its current step ends, and the bar says so: "1
  sent, read when Bash ends" in place of "1 waiting". Purple, and "N
  waiting", are for messages deck still holds.

## 0.1.22 (2026-10-28)

- Closing deck's window stops Claude at once, with its commands, a
  background job too, as y after C-D does. Before, Claude went on alone
  with no window until its turn and its jobs were done. On Linux only.

## 0.1.21 (2026-10-28)

- Under gluon, deck no longer writes "<app> screen attached" in the
  tool log at each tab switch; five or six piled up. The screen still
  goes to Claude with the next prompt.

## 0.1.20 (2026-10-28)

- C-D asks "stop it and quit? y/n" while Claude works or a command of
  its runs, a background job too; y or C-D again quits. Before, an idle
  Claude with a background job quit at once and went on alone, with no
  window, until the job ended and it had answered.
- Quitting stops Claude's commands along with it.

## 0.1.19 (2026-10-28)

- A `!` command's output shows only its last 12 lines in the answer
  pane, under a line that counts the rest. The terminal printed all of
  it while it ran, and Claude still gets all of it.

## 0.1.18 (2026-10-28)

- Hidden under gluon (another tab in front), deck drops its 1 s clock
  while Claude works, since its bar is not on screen. gluon now asks deck
  for its wait on every tab, so an idle Claude is paused there too.

## 0.1.17 (2026-10-28)

- `App::ask` sends a prompt from the app deck runs in, as if typed and
  sent with Enter; it waits in purple while Claude is busy. gluon's
  Ctrl+S uses it.

## 0.1.16 (2026-10-27)

- After 10 minutes with no turn, deck pauses Claude Code with SIGSTOP and
  lets it go on with the next prompt. An idle Claude Code woke about 25
  times a second (30 to 70 mW); a paused one costs nothing and stays
  listed in fleet. Not while Claude runs a job of its own.
  `DECK_PARK=<seconds>` sets the wait.

## 0.1.15 (2026-10-27)

- A message from another session, handed over by the fleet bus hook,
  shows as a prompt in the turn it came in, also after a restart.
  Claude Code now reports hook output to deck; deck reads only the
  fleet lines and skips the rest before parsing them.

## 0.1.14 (2026-10-27)

- The session's name in the top bar is purple (colour 13), as in fleet and
  in Claude Code's status line.

## 0.1.13 (2026-10-27)

- Under gluon, the line above the prompt is light green while deck has the
  keys, the colour gluon gives the frame of the box that has them.

## 0.1.12 (2026-10-27)

- The prompt is back on black under the thin grey line, with a black row
  between it and the status line.
- Under gluon's Home tab, deck draws in the bottom half of the screen
  (`set_area`), and tells gluon when a popup or the editor drew over the
  rest (`take_overdraw`).
- Answer text is white. It was light grey, and a line with a coloured word
  turned white after that word.
- The top bar has the same grey as the status line at the bottom.
- A long prompt breaks between words, so a word moves whole to the next
  row; only a word longer than a row is cut.

## 0.1.11 (2026-10-27)

- The prompt sits on the answer pane's colour under a thin line, instead
  of in a black strip of its own. It takes one row more.
- The tool log on the right shows every line of a prompt, not only the
  first, leaving out blank lines. A prompt longer than ten lines ends
  in "… N more lines".

## 0.1.10 (2026-10-27)

- Claude reads what a `!command` printed as soon as it ends, and answers
  it, so a script run in deck gets a reply. Before, the output waited for
  the next prompt. A reopened session shows such a turn as `! command`.
- "deck is old: restart" shows in amber at the next second of a turn, or
  the next key, after a rebuild. Before, it waited until the turn ended.
  The check is one readlink per wake, and it stops once deck is old.

## 0.1.9 (2026-10-27)

- C-Enter sends the purple prompts at once instead of after the turn. They
  turn blue when Claude reads them: at its next tool call, inside the turn
  it is on, or as the next turn if it was already writing its answer.
  deck asks Claude Code to echo each prompt it reads
  (`--replay-user-messages`), one short line per prompt.
- A reopened session shows such a prompt under the one it joined.
- The top line shows the step Claude is on and how long it has run, such
  as `Bash 1:05` or `thinking 0:31`, so a long quiet spell shows what it
  waits for. It costs nothing new: the line already redraws each second
  during a turn.
- Needs crust 0.1.69, which reads Ctrl+Enter as C-ENTER.

## 0.1.8 (2026-10-27)

- Up and Down reach the prompts of earlier runs in this folder, from deck
  and from Claude Code alike. deck now writes its prompts to Claude Code's
  `~/.claude/history.jsonl`, so they show up there too.
- `!command` runs the command in a shell, in the session's folder, with
  the terminal handed over. Claude gets what it printed with the next
  prompt, as in Claude Code.
- Up then Down brings back what you had typed but not sent.
- The answer pane follows its end, as a terminal does, so the answer before
  stays in view under a new prompt. Scrolled up to read, it stays put.
  Before, each new prompt jumped to the top of the pane.
- A reopened session shows its last ten turns, not only the last one. deck
  reads up to 32 MB from the end of the transcript for them, 1 to 63 ms on
  the biggest transcripts here, and parses only prompt and answer lines.
- Opening a session read its whole transcript, 773 MB for one, to find the
  folder it started in. deck now reads the first 200 KB; that open went
  from 479 to 52 ms.
- C-D quits at once. deck waited for Claude Code to end, 0.7 s when idle and
  up to 3 s in a turn. Now Claude Code ends on its own after deck has gone,
  in its own process group so closing the window does not cut it off. A
  turn still running is stopped, as before.
- C-D during a turn first says "Claude is working: C-D again stops the turn
  and quits", since quitting cuts the turn. A reopened session marks a turn
  that was cut with "✗ stopped"; before, its prompt stood with no answer
  and the session looked stuck.
- A session reopened after Claude Code compacted it showed the whole summary
  as the last prompt, in blue. deck now shows the prompt you typed.
- A prompt sent while Claude works shows at once under the running turn,
  in purple until deck hands it to Claude. Before, only the count in the
  top line showed it.
- "deck v… is old: restart" shows in bold amber, as in kastrup and tock.
  Before, it was dim grey like the version beside it.
- C-T also shows the last turn's tool calls in full, as C-O does. Under
  gluon, where deck is the Claude tab, C-O moves to the next tab.
- deck is a library too (`src/app.rs`), so gluon can run it as a tab.

## 0.1.7 (2026-10-26)

- With the HyperList drawing on, a table in an answer becomes HyperList
  Items, as in Claude Code. deck drew its lines first, and the hook then
  wrapped those lines as Items, so a table came out torn.

## 0.1.6 (2026-10-26)

- Claude's multiple-choice questions open as a menu, one per question.
  "Type an answer" takes free text; with several choices allowed, Enter
  ticks and "Done" sends. Esc answers none of them.
- When a turn ends, or Claude asks something, while another window is in
  front, a box shows (notify-send, drawn by herald). One call per turn,
  nothing while idle.
- C-F finds text in the answers and brings its row to the top; C-F then
  Enter finds the next.
- Shift+Enter starts a new line, as in Claude Code (needs crust 0.1.68).

## 0.1.5 (2026-10-26)

- C-Y copies the last answer as drawn, HyperList and all. C-S-Y copies
  what the answer pane shows, as C-Y did before.
- C-B picks the answer pane's colour in prism and keeps it in
  ~/.fleetrc, where fleet's b keeps it. A one-column pane between the
  answer and the log takes the same colour.
- The prompt grows to as many rows as it needs, up to a third of the
  screen, and then scrolls. Up and Down move between its rows. `\` then
  Enter, or C-J, starts a new line, as in Claude Code.
- C-? shows the keys in a popup. The bottom row shows deck's version at
  the right, and says so when the binary was rebuilt.
- The window is titled "Deck #tag".
- A resize no longer draws every answer again; C-L still does.

## 0.1.4 (2026-10-26)

- deck draws the HyperList itself, at the answer pane's width, so a long
  Item wraps with its "+" mark. Claude Code's style hook leaves the text
  plain when deck sets HL_RAW.
- C-Y copies what the answer pane shows (OSC 52).
- C-W and C-S-W make the answer pane a tenth wider or narrower, from half
  to nine tenths; the width is kept in ~/.cache/deck.json. Word delete
  stays on C-Backspace.

## 0.1.3 (2026-10-26)

- C-G opens the prompt in `$EDITOR` (scribe if unset), as in Claude Code.

## 0.1.2 (2026-10-26)

- Answers are drawn once: Claude Code has run its display hook on them
  already, and a second HyperList pass garbled the colour codes.
- The answer pane takes the session's background from fleet's ~/.fleetrc.
- The context window of each model is remembered in ~/.cache/deck.json, so
  the status line shows the context share before the first turn.
- A status line ready before the key reader started no longer waits for a
  key.

## 0.1.1 (2026-10-26)

- The status line has a dark grey background, apart from the answer pane.

## 0.1.0 (2026-10-26)

- First version: the answer pane, the tool log, the info bar and the status
  line, over `claude -p` in stream-json.
- A stop hook's rewrite shows as the answer, with one log line saying so.
- Permission questions are answered with y or n on the input line.
- `deck <tag>` and `deck <id>` resume a session and show its last answer.
