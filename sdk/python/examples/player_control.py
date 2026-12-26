"""Scripted player control: walk a square with WASD, jump at each corner, then walk back with MoveTo.

    export ROVE_API_KEY=rove_...
    python player_control.py --place 1818 --account Main       # launches a client
    python player_control.py --client 3                        # or uses one that's in a game
"""

from __future__ import annotations

import argparse
import sys

from rove import Rove


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--client", type=int, help="a client that's already in a game")
    p.add_argument("--place", type=int)
    p.add_argument("--account")
    args = p.parse_args()
    with Rove() as rove:
        if args.client:
            me = rove.client(args.client)
            me.wait_ready()
        elif args.place and args.account:
            launched = rove.clients.launch(args.place, account=args.account, wait=True)
            me = rove.client(launched.clients[0])
        else:
            p.error("give --client, or --place and --account")
        start = me.character()
        print(f"{start.name} at {start.position}, facing {start.look}")
        for side in ("forward", "right", "back", "left"):
            moved = me.move(side, seconds=1.5)
            jump = me.jump()
            print(f"{side:>7}: {moved.horizontal:5.1f} studs, jump rose {jump.rise:.1f} ({' > '.join(jump.states)})")
            if moved.died:
                print("died; stopping here")
                return 1
        back = me.walk_to(start.position, timeout=20)
        print(f"walk back: reached={back.reached}, {back.distance:.1f} studs left after {back.seconds:.1f} s")
        me.look_at((0, start.position.y, 0))  # face the map's center
        me.press_key("E")  # interact, in games that use E
        print("released:", me.release_all().keys or "nothing was held")
    return 0


if __name__ == "__main__":
    sys.exit(main())
