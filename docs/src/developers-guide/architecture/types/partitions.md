# Partitions
## What are Partitions
A partition is a datatype that splits some domain into parts. A good example of a partition in use is in the [Social Golfers](https://www.csplib.org/Problems/prob010/models/SocialGolfersProblem.essence.html) problem (CSPLib.org, problem #10). 

## Attributes
* Number of Parts (as a range): `numParts`, `minNumParts`, `maxNumParts`
* Cardinality of each Part (as a range): `partSize`, `minPartSize`, `maxPartSize`
* Regularity (i.e. every part has the same cardinality): `regular`

For example:
```essence
find foo : partition (maxNumParts 3, partSize 1) from int(1..5) 
$ ({1})                 i.e. 1 part of cardinality 1
$ ... 
$ ({2}, {4}, {5})       i.e. 3 parts of cardinality 3
$ ({3}, {4}, {5})       i.e. 3 parts of cardinality 3

find bar : partition (minNumParts 1, maxNumParts 3, minPartSize 2, maxPartSize 4, regular) from int(1..20)
$ ({1, 2})                           i.e. 1 part of cadinality 2
$ ({1,2,5}, {3,4,12}, {6,7,15})      i.e. 3 parts of cardinality 3
$ 
$ ({2,3}, {5})                       this would be invalid for two reasons: 
$                                       > it is not regular (different cardinalities)
$                                       > there is a minPartSize of 2, and one part has a cardinality of 1
```

## Operators
* `apart(S, P)` holds when every element of `S` belongs to `P` and no single part contains all of `S`.
* `participants`: union of all parts of a partition
* `party`: part of partition that contains specified element
* `parts`: partition to its set of parts
* `together(S, P)` holds when some part of `P` contains all of `S`.

For `P = partition({1,2},{3})`, `apart({1,2,3}, P)` is true even though `1` and `2` share a part.
Both predicates are false for `{1,4}` because `4` is outside the partition.

The occurrence representation stores a part number for each participant in `whichPart`.
The packed representation encodes the part numbers as zero-based digits of one integer. For a constant
selection such as `{1,2,3}`, both can check that the part numbers of `2` and `3` equal
the part number of `1`. For a decision set, they check whether one part number agrees
with every selected participant. Neither check needs to construct `parts(P)`.
