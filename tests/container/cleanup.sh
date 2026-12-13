#!/usr/bin/env bash
# Removes the Tidewise test images that a newer build has replaced (WBS 7.12). run.sh calls it after building.
# Test: tests/container/cleanup.test.sh.
#
# It removes only two things:
#  - tags other than `latest` of our three image names (run.sh tagged images by hash before 7.12);
#  - dangling images that carry our label (what a moved `latest` leaves behind).
# Never `system reset` or `system prune`, never `prune --all`, never `rmi --force`, so an image in use stays.
set -euo pipefail

# Read the whole list first: if podman cannot list, stop before removing anything.
images=$(podman images --format '{{.Repository}}:{{.Tag}}')

while IFS= read -r ref; do
    case "$ref" in
        localhost/tidewise-test:latest | localhost/tidewise-package-test:latest | localhost/tidewise-package-build:latest) ;;
        localhost/tidewise-test:* | localhost/tidewise-package-test:* | localhost/tidewise-package-build:*)
            podman rmi "$ref" || echo "cleanup.sh: could not remove $ref, leaving it" >&2
            ;;
    esac
done <<<"$images"

podman image prune --force --filter label=io.github.tidewise.test=1
