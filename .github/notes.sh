#!/usr/bin/env bash
# CHANGELOG.md içinden tek bir sürümün maddelerini yazar: notes.sh 0.3.0
awk -v v="$1" '/^## /{on=($2==v); next} on' CHANGELOG.md | sed '/./,$!d'
