#!/usr/bin/env python3
"""Where does a scenery tile sit? -> `lat,lon,alt` for `fgviewer --focus`.

`decode_binobj` writes the tile's ECEF origin on the `# gbs` line. For an
airport tile that point *is* the airport reference point, so it is the natural
camera focus (FG's own `--airport` uses the same data). For a terrain tile the
origin is a corner of the 1/8-degree cell: the caller passes the cell's
centre in degrees instead (lon/lat of the block, then the sub-tile from the
name, as `scripts/terrain-block.sh` computes).

WGS84, closed form (Bowring): millimetres, i.e. far below anything the camera
needs.
"""
import math
import sys

A = 6378137.0
F = 1 / 298.257223563
B = A * (1 - F)
E2 = 1 - (B * B) / (A * A)
EP2 = (A * A - B * B) / (B * B)


def ecef_to_geod(x, y, z):
    lon = math.atan2(y, x)
    p = math.hypot(x, y)
    th = math.atan2(z * A, p * B)
    lat = math.atan2(
        z + EP2 * B * math.sin(th) ** 3, p - E2 * A * math.cos(th) ** 3
    )
    n = A / math.sqrt(1 - E2 * math.sin(lat) ** 2)
    alt = p / math.cos(lat) - n
    return math.degrees(lat), math.degrees(lon), alt


def center(path):
    """(lat, lon, alt) of the tile centre from its `# gbs` line, or None."""
    # Same window as the renderer (`obj::origin_of_file`): the header, then the
    # geometry starts.
    with open(path, "r", errors="replace") as f:
        for _ in range(200):
            line = f.readline()
            if not line:
                break
            if line.startswith("# gbs "):
                x, y, z = (float(v) for v in line.split()[2:5])
                return ecef_to_geod(x, y, z)
    return None


def main():
    if sys.argv[1] == "--select":
        # --select <dir with decoded OBJs> <lat> <lon> <dlat> <dlon>
        # Prints, one per line, the OBJs whose centre is inside the box: the
        # tile grid is 1/4 deg in longitude and 1/8 deg in latitude, so the
        # neighbours are found **geometrically** from the data (the tile *name*
        # is an index, not an offset).
        directory, lat, lon, dlat, dlon = (
            sys.argv[2],
            float(sys.argv[3]),
            float(sys.argv[4]),
            float(sys.argv[5]),
            float(sys.argv[6]),
        )
        import glob
        import os

        picked = []
        for path in sorted(glob.glob(os.path.join(directory, "*.obj"))):
            c = center(path)
            if c is None:
                continue
            if abs(c[0] - lat) <= dlat and abs(c[1] - lon) <= dlon:
                picked.append((c[0], c[1], path))
        for _, _, path in sorted(picked):
            print(path)
        return
    path = sys.argv[1]
    c = center(path)
    if c is None:
        sys.exit(f"gbs-to-geod: nessuna riga '# gbs' in {path}")
    print(f"{c[0]:.6f},{c[1]:.6f},{c[2]:.1f}")


if __name__ == "__main__":
    main()
