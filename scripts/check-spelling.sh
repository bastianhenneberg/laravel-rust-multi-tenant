#!/usr/bin/env bash
# The package writes US English: a British spelling in its code, its docs or its pages is a slip. Files not added
# yet are read too. Never read: the changelog, which keeps what earlier releases said, the German docs, the lock
# files, this script and the agents' skills, which are others' text. What a package has to spell the British way
# stands in `scripts/spelling-exceptions`, each with its reason above it: `skip <file>` leaves out that one file,
# `word <word>` takes that whole word, itself a British spelling, out of a line, so the rest of the line is still
# read. Anything else there stops the check with exit code 2, as does a check that couldn't read everything.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

verbs='recognis|normalis|capitalis|organis|initialis|serialis|authoris|customis|optimis|summaris|prioritis|categoris|'
verbs+='standardis|utilis|sanitis|tokenis|memoris|visualis|localis'
british="($verbs)(e|ed|es|er|ers|ing|ation|ations|able|ability)|analys(e|es|ed|ing)\\b|"
british+='colour|behaviour|favour|honour|neighbour|centre|cancell(ed|ing)|labell(ed|ing)(?!by)|travell(ed|ing|er)|'
british+='modell(ed|ing)|catalogue|licence|misspelt|whilst'

paths=(':!CHANGELOG.md' ':!*.de.md' ':!*.lock' ':!package-lock.json' ':!scripts/check-spelling.sh' ':!.agents')
excused=()
if [[ -f scripts/spelling-exceptions ]]; then
    while read -r kind value; do
        case $kind in
            '' | '#'*) ;;
            skip)
                if [[ ! -f $value ]]; then
                    echo "scripts/spelling-exceptions: \`skip $value\` names no file." >&2
                    exit 2
                fi
                paths+=(":(exclude,literal)$value")
                ;;
            word)
                if [[ ! $value =~ ^[A-Za-z0-9._-]+$ ]] || ! grep -q -i -P "$british" <<<"$value"; then
                    echo "scripts/spelling-exceptions: \`word $value\` is not one word with a British spelling." >&2
                    exit 2
                fi
                excused+=("$value")
                ;;
            *)
                echo "scripts/spelling-exceptions: \`$kind\` is neither \`skip\` nor \`word\`." >&2
                exit 2
                ;;
        esac
    done <scripts/spelling-exceptions
fi

status=0
found=$(git grep --untracked -n -I -i -P "$british" -- . "${paths[@]}") || status=$?
case $status in
    0) ;;
    1) exit 0 ;;
    *)
        echo "git grep failed with exit code $status: the spelling was not checked." >&2
        exit 2
        ;;
esac

for word in "${excused[@]}"; do
    found=$(WORD=$word perl -pe 's/(?<![\w-])\Q$ENV{WORD}\E(?![\w-])//gi' <<<"$found") || {
        echo "perl failed: the spelling was not checked." >&2
        exit 2
    }
done
slips=$(grep -i -P "$british" <<<"$found") || status=$?
case $status in
    0)
        echo "$slips"
        echo "British spelling above: write it in US English." >&2
        exit 1
        ;;
    1) exit 0 ;;
    *)
        echo "grep failed with exit code $status: the spelling was not checked." >&2
        exit 2
        ;;
esac
