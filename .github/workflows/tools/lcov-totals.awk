# The PR comment needs only the covered and total line and branch counts.
BEGIN { FS = ":" }
$1 == "LH"  { lines_hit += $2 }
$1 == "LF"  { lines_found += $2 }
$1 == "BRH" { branches_hit += $2 }
$1 == "BRF" { branches_found += $2 }
END {
    printf "LH:%d\nLF:%d\nBRH:%d\nBRF:%d\n", lines_hit, lines_found, branches_hit, branches_found
}
