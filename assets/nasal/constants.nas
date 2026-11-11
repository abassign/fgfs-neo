# SPDX-License-Identifier: GPL-2.0-or-later
#
# Unit constants of FlightGear's `$FG_ROOT/Nasal/globals.nas` (same values, same
# names). Aircraft scripts use them unqualified (`D2R`, `FT2M`, `LB2KG`, …), so
# they belong to the global namespace — which is why they are not loaded as a
# module.
#
# Only the constants are taken: the helpers in that file (`setlistener`,
# `fgcommand`, `cmdarg`, `interpolate`, `assert`, …) wrap FlightGear internals
# (`props.wrapNode`, `caller()`) that the renderer binds natively instead, and
# overriding them here would replace working implementations with a wrapper.

var D2R = math.pi / 180;               # degree to radian
var R2D = 180 / math.pi;               # radian to degree

var FT2M = 0.3048;                     # feet to meter
var M2FT = 1 / FT2M;
var IN2M = FT2M / 12;
var M2IN = 1 / IN2M;
var NM2M = 1852;                       # nautical miles to meter
var M2NM = 1 / NM2M;

var KT2MPS = 0.5144444444;             # knots to m/s
var MPS2KT = 1 / KT2MPS;

var FPS2KT = 0.5924838012958964;       # fps to knots
var KT2FPS = 1 / FPS2KT;

var LB2KG = 0.45359237;                # pounds to kg
var KG2LB = 1 / LB2KG;

var GAL2L = 3.785411784;               # US gallons to liter
var L2GAL = 1 / GAL2L;
