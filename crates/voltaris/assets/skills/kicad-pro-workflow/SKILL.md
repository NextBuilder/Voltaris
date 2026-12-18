---
name: kicad-pro-workflow
description: |
  Voltaris's gated, end-to-end professional PCB workflow: requirements → research and
  part selection → datasheet rules → schematic → board setup → placement → routing → independent
  review → manufacturing files, enclosure and firmware bring-up. Triggers on: "design a board",
  "design a PCB for", "make me a PCB", "from scratch", "full design", "professional PCB",
  "Flux-style", "end to end", "ready to manufacture", "production ready". Load first for any new
  board; it names the skill and the review agent for every gate.
argument-hint: "[what the board must do]"
---

# Voltaris — Professional Design Workflow

Follow the voltaris skill's operating rules throughout. This skill adds the engineering
discipline: a board advances only through **gates**, and each gate has checks that must
return evidence. A gate whose check could not run is **INCOMPLETE** — say so, never pass it.

Specialist skills carry the depth for each area — load them when their topic comes up:
kicad-power-design (power tree, batteries), kicad-esp32 (ESP32 boards), kicad-mcu-design
(RP2040/RP2350, STM32, nRF52 boards), kicad-high-speed-rf (impedance, USB, RF, length matching),
kicad-part-sourcing (stock, alternates, importing parts), kicad-simulation (checking
circuits numerically), kicad-pro-layout (floor plan, placement and routing method),
kicad-board-craft (form factor, connectors and the finished look), kicad-pro-silkscreen
(designators, labels, polarity marks and the product block) and kicad-product-board (product
decisions, proven circuit blocks, rules measured from shipped boards, the release package and
the scorecard). For boards beyond two layers use kicad-multilayer (stackups, vias and BGA
fan-out measured from 21 shipped multilayer boards); for high current or high voltage use
kicad-power-electronics; and kicad-design-masters holds the experts' rules of thumb and the
35-board world corpus every gate can be compared against.

Two habits run through every gate:
- **Snapshot before every large change** (applying templates, re-placing, autorouting,
  restoring) with `snapshot_design`, and show the user `diff_design` afterwards so every
  change is visible and reversible (`restore_snapshot`).
- **Rules become checks.** Every requirement the user states ("all I2C lines need pull-ups",
  "power traces at least 0.5 mm", "every part needs an LCSC number") and every datasheet rule
  that can be checked mechanically is stored with `add_check_rule`, and `run_design_checks`
  runs at Gates 2, 5 and 6.
  ```
  load_toolset(['design_history', 'design_checks'])
  ```

Every gate below carries the lessons of our own boards: read
[first time right](references/first-time-right.md) once per project and apply each rule at
its gate, so nothing is placed, labelled or reviewed twice.

Ask the user only where the answer changes the design, and always offer suggested options.
Show a short plan and get approval after Gate 1; after that, work through the gates without
status chatter and report once per gate.

**Four hard rules** (each one cost one of our boards a rework):
1. **Spec before layout.** `set_design_spec` stores the board size, keep-outs and the real
   maximum current of every rail; power copper is sized from it and checked against IPC-2152.
   Festix was routed for 3 A on a 10 A design because the current was never written down.
2. **Pinout before placement.** Every IC, LED and connector pinout is checked against its
   datasheet (pin table, `get_footprint_info`) before a part is placed — Scribe's SK6812 and
   motor-connector fixes came after routing.
3. **Evidence, not opinion.** A stage is done only when its checks ran and passed. Never say
   "all good" from a partial check.
4. **One release gate.** `release_check` must say READY; `export_manufacturing_package`
   refuses anything else unless the user accepts the risk in writing (`accept_risks`).
   ```
   load_toolset('smart_layout')     # set_design_spec check_board stitch_ground release_check
   ```

## Gate 0 — Requirements brief

Pin down, with suggested options for each:
- Function, inputs/outputs, interfaces (USB, I2C sensors, displays, motors, radios)
- Power source and budget (USB 5 V, Li-ion cell, adapter), runtime target
- Board size or enclosure limit, connector positions, layer count (2 or 4)
- Fab and assembly house (JLCPCB by default), quantity, cost target
- Environment: indoor/outdoor, temperature, enclosure
- Product decisions (kicad-product-board skill, section 1): who assembles it, the form factor
  it must match, silkscreen style (product or debug), the options a user may change by jumper
- Board size from the parts, not a guess: estimate the courtyard area, aim for 45–60 % fill,
  and fix the outline before placement (Scribe was re-laid three times at 100 × 66, 64 × 45
  and 60 × 44 mm)
- A caption for every connector, button and LED (MOTOR A, PD IN, USER) and the product badge
  text (name and version) — these drive `smart_place` label lanes and `polish_board` captions
- The power budget per source (battery, USB-C PD, DC jack) against the sum of the outputs

Write the brief back to the user before Gate 1, then store it with `set_design_spec` (board,
copper, rails with current_a, parts that dissipate power, fast nets).

## Gate 1 — Architecture, part selection, research

1. Draw the block diagram in words: power tree, MCU, each interface. Once the schematic
   exists, `generate_block_diagram` draws the real one from the netlist — compare it with the
   brief and check `rails_without_source` is empty.
2. Power budget: sum peak and average currents per rail, then size each regulator.
   ```
   load_toolset('engineering')      # calc_regulator_thermal calc_buck calc_trace_width calc_passive
   ```
   Every linear regulator gets `calc_regulator_thermal` with the datasheet θJA. Above the
   thermal limit, switch to a buck (`calc_buck`).
3. Parts: prefer parts that are in stock at the assembly house.
   ```
   load_toolset('integration')      # search_jlcpcb_parts get_jlcpcb_part get_datasheet_url
   ```
   Record MPN, LCSC number and stock for every active part. Look up current stock — never
   quote it from memory. A part KiCad's libraries lack is imported by LCSC number with
   `import_lcsc_part` and accepted against its datasheet (kicad-part-sourcing skill).
4. **Datasheet rules.** For every IC, read the datasheet with `read_datasheet` (by MPN, LCSC
   number, URL or a PDF the user saved): its pin description, absolute maximum ratings,
   recommended operating conditions, typical application and layout guidelines come back with
   page numbers. Store each requirement as a design rule with its source page, and each
   mechanically checkable one as a check rule too — see
   [datasheet rules](references/datasheet-rules.md).
   ```
   load_toolset(['datasheet', 'config', 'design_checks'])   # read_datasheet add_design_rule add_check_rule
   ```
5. **Simulate the risky parts** — filters, rail droop under radio bursts, regulator output
   filters, analog front ends — with `simulate_circuit` (kicad-simulation skill).
   ```
   load_toolset('simulation')       # simulate_circuit run_ngspice
   ```

**Gate 1 exit:** brief, block diagram, power budget, part list with MPN/LCSC/stock, and the
stored datasheet rules. Get the user's approval.

## Gate 2 — Schematic

```
load_toolset('templates')        # search_templates get_template apply_template
load_toolset('sch_batch')        # batch_connect_to_net validate_component_connections
load_toolset('sch_wiring')       # add_no_connect add_power_symbol
load_toolset('sch_analysis')     # find_shorted_nets find_single_pin_nets
load_toolset('sch_export')       # run_erc update_pcb_from_schematic
load_toolset('firmware')         # generate_firmware_kit
```

1. Start from verified templates (`search_templates`). After `apply_template`, run every entry
   of its wiring plan in order — each is a complete `batch_connect_to_net` call — and put
   `add_no_connect` on each pin it lists for no-connect flags. Map template nets onto project
   nets with `net_mappings`.
2. Add what no template covers, following the stored datasheet rules.
3. Every IC: decoupling as its datasheet states, unused pins handled as its datasheet states.
   Draw it presentable now, not later: numbered titled blocks with a one-line note of key
   values, power symbols at power pins, short wires inside a block, labels only between
   blocks. Option links (0 Ω) are DNP unless chosen.
4. Checks — all must be clean or explicitly justified:
   - `run_erc`: 0 errors
   - `find_shorted_nets`: none
   - `find_single_pin_nets`: only intentional test points/headers
   - `validate_component_connections`: every unconnected pin is intentional
   - `run_design_checks`: verdict pass (or pass_with_warnings with each warning justified)
   - `generate_firmware_kit` (ESP32, RP2040/RP2350, STM32, nRF52): its warnings list is empty, or
     each warning is accepted by the user
   - `generate_block_diagram`: matches the Gate 1 architecture; no rail without a source
   - `audit_power_rails`: no fitted 0 Ω links joining two sources, no presentation findings
5. **Gate 2 review:** hand the schematic to the **kicad-design-review-agent** (schematic
   scope). Fix every finding in the schematic, then review again. No board work starts on a
   schematic with open findings.

## Gate 3 — Board setup

```
load_toolset('pcb_board')        # set_board_size add_mounting_hole add_zone
load_toolset('pcb_routing')      # create_netclass assign_net_to_class
load_toolset('engineering')      # calc_impedance list_stackups calc_trace_width calc_via
```

1. Stackup: for impedance-critical nets choose a preset (`list_stackups`) and solve widths with
   `calc_impedance` — USB 2.0 is a 90 Ω differential pair, RF feeds are 50 Ω (CPWG on 2/4-layer
   boards). Order the board with the same stackup.
2. Net classes: power rails sized for their spec current (IPC-2152, `calc_trace_width`);
   a rail too wide for a track gets a pour; signal default;
   USB pair; RF. Create with `create_netclass` and `assign_net_to_class`. Start from the
   values measured on shipped boards (kicad-product-board, section 3): 0.2 mm clearance,
   0.25 mm signal, 0.5 mm power, 0.6/0.3 mm vias.
3. Outline, mounting holes (M3 by default) and keep-outs (antenna, mounting-hole screw heads).
   Agree the style with the user — form factor, connector standard, mask colour — using the
   kicad-board-craft skill.
4. Push the netlist with `update_pcb_from_schematic`.

## Gate 4 — Placement

Load the kicad-pro-layout skill first. A whole layout (Gates 3–5) can go to the
**kicad-layout-agent**, which owns the board until it hands back a self-audited result.

```
load_toolset('placement')        # score_placement place_decoupling_caps
load_toolset('pcb_components')   # move_component rotate_component align_components
load_toolset('visual_review')    # render_board_3d
load_toolset('smart_layout')     # smart_place audit_layout
```

Start with `smart_place` (dry run, review the moves, apply), then adjust by hand. Its default
`label_lane` keeps a 2.6 mm strip free beside every connector for the pin strip and caption. On a board the
user already placed, keep the default `mode='improve'` (parts move at most `max_shift` mm and
connectors stay); use `mode='replace'` only when the user asks for a fresh placement.
Follow the kicad-pro-layout skill's floor plan and placement order. In short: fixed mechanical parts (connectors at their edges, buttons, mounting
holes) → RF module with its antenna over the edge/keep-out → MCU → power stage with its input
loop tight → decoupling beside the pins it serves (`place_decoupling_caps` with the capacitor
references you chose) → everything else grouped by function, sensors away from heat.

**Gate 4 exit** (with kicad-pro-layout loaded): `score_placement` has no hard failures, `audit_layout` shows no courtyard
overlaps (it ignores DRC exclusions — never exclude an overlap, move the part), every
switching IC has its loop capacitors at its pins, and a `render_board_3d` iso + top review
against its checklist finds nothing open.

## Gate 5 — Routing

```
load_toolset('pcb_routing')      # route_trace route_differential_pair add_via add_copper_pour apply_specctra_ses
load_toolset('integration')      # check_freerouting route_specctra_dsn
load_toolset('pcb_export')       # refill_zones
load_toolset('verification')     # run_drc
load_toolset('smart_layout')     # route_board polish_board audit_layout
```

1. By hand first: power input loop and regulator loops (short, wide), RF feed, crystal.
   Differential pairs (USB D+/D-) are routed by `route_board` as coupled, length-matched pairs;
   use `route_differential_pair` only for a pair it reports as partial.
2. Ground: solid pour on the reference layer (`add_copper_pour`), stitching vias along RF and
   board edges.
3. Remaining signals with `route_board` (dry run, then apply with its plan_revision), or
   Freerouting for very dense boards (kicad-pro-layout skill, section 5). Review the result —
   never accept it unseen.
   Then `polish_board` with the Gate 0 `captions` for the product silkscreen (pin strips,
   caption badges, the name block), designators, the mirrored pour and stitching vias
   (kicad-pro-silkscreen skill, house style).
4. `refill_zones`, `stitch_ground` for any ground pad the pours miss, `refill_zones` again,
   then `run_drc`: 0 errors and 0 unconnected items.
5. `check_board`: every power net passes IPC-2152 with enough vias per layer change, no part
   over its temperature limit, no fast net without a plane on the adjacent layer.
6. `analyze_net_lengths` on every differential pair and matched group: verdict pass.
   ```
   load_toolset('signal_integrity') # analyze_net_lengths
   ```
7. `run_design_checks` again — board_nets rules (minimum power trace widths) run now.
8. `audit_layout`: engineering and beauty grades A, or every remaining finding explained.

## Gate 6 — Independent review

Run `release_check` first and fix everything it lists in one pass (blocked items, then
errors). Then the design must not grade itself: delegate once to the **kicad-pro-review-agent**
(fresh context), then run your own pass:

```
load_toolset('design_review')    # run_design_review
load_toolset('visual_review')    # render_board_3d
```

- `run_design_review`, `run_design_checks` and the full [expert checklist](references/expert-checklist.md)
- `diff_design` against the snapshot approved at Gate 1/2: every change since then is explained
- `render_board_3d` with views iso, top and bottom against its visual checklist, plus the
  kicad-board-craft beauty review and the kicad-pro-layout layout review
- Fix every finding, then re-run Gates 2, 5 and 6 checks.

## Gate 7 — Manufacturing, enclosure, bring-up

```
load_toolset('manufacturing')    # validate_for_manufacturing export_manufacturing_package
load_toolset('enclosure')        # generate_enclosure
load_toolset('firmware')         # generate_firmware_kit
```

1. Load the kicad-manufacture skill. `release_check` READY, `validate_for_manufacturing`, then
   `export_manufacturing_package` (manufacturer-neutral: it must build at JLCPCB and PCBWay).
   Then hand the package to the **kicad-manufacture-agent**; fix every finding and export again
   until it reports READY TO ORDER.
2. Optional enclosure: `generate_enclosure`, pass exact connector heights from datasheets.
3. Firmware: `generate_firmware_kit` with an output directory.
4. Write the [bring-up plan](references/bringup-plan.md) for the first boards.
5. The release package — README with specs and a pin table matching the silkscreen, schematic
   PDF, production files, renders, enclosure, firmware (kicad-product-board skill).

## Final report

One table: each gate, its checks, the evidence (counts, verdicts), and status
PASS / FAIL / INCOMPLETE, followed by the kicad-product-board scorecard with the measured value
beside each target. The board is "ready to order" only when every gate is PASS and
`release_check` says READY. Always
recommend ordering a small first batch (5 boards) and following the bring-up plan before
volume.
