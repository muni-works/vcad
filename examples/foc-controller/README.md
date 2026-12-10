# FOC BLDC controller (vcad loon ECAD)

`foc.loon` is a complete schematic and board for a field-oriented-control BLDC motor controller. It has 111 parts and 72 nets, placed on a 4-layer board of **80 × 60 mm** (re-placed for routability; see *Fab-prep status*).

## Spec
- Input: 10–30 V (24 V nominal), through an XT30 connector (XT30U-M vertical).
- Current: 20 A continuous per phase.
- Power stage: 6× BSC028N06LS3 MOSFETs (60 V, 2.8 mΩ) and a FAN7388 3-phase bootstrap gate driver.
  - The driver runs from 12 V.
  - Gate resistors are 10 Ω.
  - Bootstrap parts are BAT46W diodes with 1 µF caps.
- Current sensing: three 1 mΩ 2512 shunts on the low side. Each one feeds a 1 k / 1 nF RC filter with a 20 k bias to 3V3A, then goes into the STM32G431's **internal** OPAMP1/2/3 in PGA mode.
  - The bias sets about 0.157 V of offset, which allows bidirectional current.
  - With a PGA gain of 16, ±20 A comes out as about ±0.32 V around 2.5 V.
- Bus capacitance: 4× 10 µF 50 V in 1210, 2× 220 µF 35 V electrolytics, and 100 nF per half-bridge.
- Rails:
  - LM5164 (COT buck with type-3 ripple injection) takes VBUS to 12 V. UVLO is about 7.8 V. Below about 13 V of input the 12 V rail drops out and simply follows the input.
  - AP62300 takes 12 V to 3.3 V.
  - 3V3A comes from a ferrite bead and feeds VDDA and VREF+.
- Sensing:
  - VBUS divider (100k/5k1), which gives 1.46 V at 30 V.
  - 10 k NTC near the bridge.
  - 3× phase-voltage dividers (39k/2k2) for sensorless start.
- Interfaces:
  - AS5047D magnetic encoder on SPI1 (its ABI outputs are left unconnected, to free the congested MCU edge). It is on the back side at the board centre (30, 22.5) for an on-axis magnet.
  - TCAN330 CAN transceiver with a JST-GH 4-pin connector and a 120 Ω termination enabled by a solder jumper.
  - USB-C at full speed, with 5k1 CC pulldowns. VBUS is only sensed and never powers the board.
  - TC2030-NL Tag-Connect for SWD.
  - Status LED and a user button.
- Board and rules:
  - Process: JLC-class 4-layer, 0.1/0.1 mm trace/space, 0.45/0.2 mm vias, 0.3 mm edge clearance, 0.291 mm hole-to-hole.
  - Net classes: POWER 0.8 mm (0.6/0.3 vias), GATE 0.3 mm, SIGNAL/default 0.1 mm.

## Layer use
| Layer | Use |
|---|---|
| F.Cu | all parts except four; GND pour over the whole board; signal routing |
| In1.Cu | GND plane (whole board) |
| In2.Cu | split power plane: VBUS over the power stage (y > 33.5) and the LM5164 input strip (x < 11.5); +12V over the driver/regulator area; +3V3 over the MCU/USB/CAN area (1 mm gaps between regions) |
| B.Cu | GND pour; AS5047D (centre, on-axis magnet), its two caps, and some MCU decoupling caps |

71 fixed stitching vias (`EcadVia`, with short `EcadTrace` stubs) tie every VBUS/+12V/+3V3 SMD pad inside its In2 region to that plane. Fixed F.Cu traces join the three source pins of each FET.

## Fab-prep status (mew, `vcad fab-prep foc.pcb.json`, calibration OFF)
`VERDICT: zero route-attributable violations (62 on the finished board, 127 on the same board stripped of all routing)`. Gerbers, drill files, BOM, pick-and-place and a KiCad board are in `fab/`.

| rule | baseline | final | route-attributable |
|---|---|---|---|
| Keepout | 1 | 1 | 0 |
| NetIslands | 3 | 0 | 0 |
| UnconnectedNet | 72 | 48 | 0 |
| UnstitchedPad | 51 | 13 | 0 |
| **TOTAL** | 127 | 62 | 0 |

**"Converged" does not mean fully routed.** fab-prep's convergence test is "no route-attributable violations and no connectivity regression". The opening pass routed 64 of 127 connections, proved 38 infeasible and left 25 unknown, so **48 nets are still not fully connected** on the finished board. This board is not ready to order: the remaining connections need routing (by hand in KiCad from `fab/board.kicad_pcb`, or after router improvements).

**Converging needed a fab-prep code fix.** The stock fab-prep passes no terminal layers to the window router (`&[]` in `vcad-ecad-fabprep/src/verdict.rs`). The router then attaches SMD pads on any free layer and commits stubs on inner/back layers with no via. Every routed connection becomes a pad-less island, the connectivity guard sees a regression, and fab-prep fails closed on *any* SMD board: a 3-resistor test board failed the same way. `fab-prep-terminal-pinning.patch` pins each terminal to its live layers (the same logic as `vcad-ecad-pcb/examples/cm5_verdict.rs`). It is applied, uncommitted, in mew's `~/Developer/vcad-foc` worktree, and `fab/` was produced by that patched binary.

## Open design risks
- **48 nets unrouted** (see above). These include phase/shunt/gate connections and several MCU pins.
- **Blind/buried vias:** the router used layer-pair vias (`drill-F_Cu-In1_Cu.drl` etc.). JLC's standard 4-layer process is through-hole vias only, so restrict the routing to through vias or pay for HDI.
- **Current capacity:** POWER traces are 0.8 mm (down from the spec's 2 mm, which coarsened the router grid to 2.4 mm and walled every pad in). 20 A needs the phase/shunt copper added as pours, or the power traces widened by hand after routing. The VBUS/GND planes carry the bus current.
- **Keepout (1):** the DRC flags J8 (TC2030) against its *own* footprint keepout (the no-via field between its pogo pads). It is a self-hit; KiCad excludes a footprint's own keepout. No placement clears it.
- **UnstitchedPad (13):** VBUS/+12V/+3V3 pads that sit outside their own In2 region (e.g. the VBUS divider by the MCU). They connect only through routed traces.
- **Tight rules:** 0.1 mm trace/space and 0.291 mm hole-to-hole are inside JLC's 4-layer capability, but not its cheapest tier.

## Block diagram
```
 XT30 VBUS ──┬─ bulk caps ─┬──────────── 3x half-bridge (Q1H/L..Q3H/L) ── PHASE A/B/C pads
             │             │                    │ low-side source
             │             │                RS1..3 1mΩ ── GND
             │             │                    │ SH_x → RC+bias → OPAMP1/2/3 VINP (PA1/PA7/PB0)
             ├─ LM5164 ─ +12V ─┬─ FAN7388 (HO/LO → 10Ω → gates, bootstrap from 12V)
             │                 └─ AP62300 ─ +3V3 ─ FB1 ─ +3V3A (VDDA/VREF+)
             └─ divider → PA0                    │
                                       STM32G431CBU6 ── TIM1 6ch → FAN7388 HIN/LIN
                                         │  │  │  └── SPI1 + ABI → AS5047D (back, centre)
                                         │  │  └──── FDCAN1 (PB8/PB9) → TCAN330 → JST-GH
                                         │  └─────── USB FS (PA11/PA12) → USB-C
                                         └────────── SWD → TC2030, LED, button, NTC, VPHx
```

## MCU pin map (STM32G431CBU6, UFQFPN-48)
| Function | Pin | Pad | Function | Pin | Pad |
|---|---|---|---|---|---|
| PWM_AH (TIM1_CH1) | PA8 | 30 | PWM_AL (TIM1_CH1N) | PB13 | 26 |
| PWM_BH (TIM1_CH2) | PA9 | 31 | PWM_BL (TIM1_CH2N) | PB14 | 27 |
| PWM_CH (TIM1_CH3) | PA10 | 32 | PWM_CL (TIM1_CH3N) | PB15 | 28 |
| ISNS_A (OPAMP1_VINP) | PA1 | 9 | VPH_A (ADC2_IN17) | PA4 | 12 |
| ISNS_B (OPAMP2_VINP) | PA7 | 15 | VPH_B (ADC2_IN5) | PC4 | 16 |
| ISNS_C (OPAMP3_VINP) | PB0 | 17 | VPH_C (ADC12_IN14) | PB11 | 24 |
| VBUS_SNS (ADC12_IN1) | PA0 | 8 | NTC_SNS (ADC1_IN11) | PB12 | 25 |
| SPI1_SCK | PB3 | 41 | SPI1_MISO | PB4 | 42 |
| SPI1_MOSI | PB5 | 43 | ENC_CS | PA15 | 38 |
| (spare, was ENC_A) | PB6 | 44 | (spare, was ENC_B) | PB7 | 45 |
| (spare, was ENC_I) | PC10 | 39 | USB_VSNS | PB2 | 19 |
| USB_DM | PA11 | 33 | USB_DP | PA12 | 34 |
| FDCAN1_RX / BOOT0 | PB8 | 47 | FDCAN1_TX | PB9 | 46 |
| SWDIO | PA13 | 36 | SWCLK | PA14 | 37 |
| NRST | PG10 | 7 | OSC_IN / OSC_OUT (8 MHz) | PF0 / PF1 | 5 / 6 |
| LED_STAT | PC6 | 29 | BTN | PC13 | 2 |
| VDD | — | 1, 23, 35, 48 | VDDA / VREF+ | — | 21 / 20 |

## Notes / caveats
- **PB8 is both BOOT0 and FDCAN1_RX.** USB uses PA11/PA12, so FDCAN1 has to use PB8/PB9. Program the option bytes `nSWBOOT0=0, nBOOT0=1` so the transceiver's recessive-high RXD cannot force the bootloader at reset. R10 (10 k pulldown) is still fitted.
- The FAN7388 has no fault or enable pin. Check its input polarity against the datasheet before writing firmware.
- POWER-class nets (2 mm wide) also land on small pads: the driver VS pins, the 0603 filter resistors and the dividers. Expect DRC necking there, or move those taps to a narrower trace.
- J6 pin 1 (the power pin of the CAN connector) is left unconnected on purpose.
- The phase-to-column mapping was changed to C | B | A from left to right, to match the FAN7388 pin order, and the FETs are rotated 270° so the half-bridge stacks drain / switch node / source to shunt.
- The SWO pin of the TC2030 is unused, because PB3 is SPI1_SCK.
- Pin binding is by pad number throughout: REF.PIN means the KiCad pin number.
