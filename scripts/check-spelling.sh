#!/usr/bin/env bash
# The package writes US English: a British spelling in its code, its docs or its pages is a slip. Files not added
# yet are read too. Never read: the changelog, which keeps what earlier releases said, the German docs, the lock
# files, this script and the agents' skills, which are others' text. What a package has to spell the British way
# stands in `scripts/spelling-exceptions`, each with its reason above it: `skip <path>` leaves a file out,
# `word <word>` takes just that word out of a line, so whatever else stands on the line is still read.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

verbs='recognis|normalis|capitalis|organis|initialis|serialis|authoris|customis|optimis|summaris|prioritis|categoris|'
verbs+='standardis|utilis|sanitis|tokenis|memoris|visualis|localis'
british="($verbs)(e|ed|es|er|ers|ing|ation|ations)|analys(e|es|ed|ing)\\b|"
british+='colour|behaviour|favour|honour|neighbour|centre|cancell(ed|ing)|labell(ed|ing)(?!by)|travell(ed|ing|er)|'
british+='modell(ed|ing)|catalogue|licence|misspelt|whilst'

paths=(':!CHANGELOG.md' ':!*.de.md' ':!*.lock' ':!package-lock.json' ':!scripts/check-spelling.sh' ':!.agents')
excused=()
if [[ -f scripts/spelling-exceptions ]]; then
    while read -r kind value; do
        case $kind in
            '' | '#'*) ;;
            skip) paths+=(":!$value") ;;
            word) excused+=("$value") ;;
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
    found=$(perl -pe 's/\Q'"$word"'\E//gi' <<<"$found")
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
