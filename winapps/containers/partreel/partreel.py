"""Command line for PartReel's fetch module: search, or add one part to /work."""
import json
import sys

import partreel_core as core

USAGE = "usage: partreel search <words...> | partreel add <part-id>"


def main(argv):
    try:
        if len(argv) >= 2 and argv[0] == "search":
            for part in core.search(" ".join(argv[1:]), limit=20):
                print(part.get("id"), part.get("name", ""), sep="\t")
        elif len(argv) == 2 and argv[0] == "add":
            done = core.install_part(argv[1], "/work")
            detail = core.part_detail(argv[1])
            done["license"] = detail.get("license")
            done["verified"] = detail.get("verified")
            done["dimensions_source"] = detail.get("dimensions_source")
            print(json.dumps(done, indent=1, ensure_ascii=False))
        else:
            print(USAGE, file=sys.stderr)
            return 2
    except core.FetchError as err:
        print(f"partreel: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
