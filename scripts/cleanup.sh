#!/bin/bash
# Removes the containers and networks in which programs run, of every CodeRunner server on
# this machine. You rarely need it: the server does this itself when it stops, and when it
# starts again after a crash. Stop the server before you use it.

set -e

containers=$(docker ps -aq --filter label=coderunner.server)
if [ -n "$containers" ]; then
    # shellcheck disable=SC2086 # one ID per word
    docker rm -f -v $containers > /dev/null
fi
networks=$(docker network ls -q --filter label=coderunner.server)
if [ -n "$networks" ]; then
    # shellcheck disable=SC2086
    docker network rm $networks > /dev/null
fi
echo "Removed $(echo "$containers" | grep -c .) containers and $(echo "$networks" | grep -c .) networks."
