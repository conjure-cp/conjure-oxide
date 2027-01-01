#!/bin/sh
set -eu

conjure-oxide pretty model.essence --output-format=expression-domains
conjure-oxide pretty comprehension-alias.essence --output-format=expression-domains
