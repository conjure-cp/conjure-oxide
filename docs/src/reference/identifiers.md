# Identifiers

An identifier is a unique name assigned to a [value](statements/letting.md#value-declaration), [parameter](statements/given.md), [decision variable](statements/find.md), or [named domain](statements/letting.md#domain-declaration).

```essence
$ a, myThing, and x` are all identifiers.
letting a be [...]
given myThing: [...]
find x': [...]
```

Any valid identifier must follow these rules:

- Identifiers must **consist** of letters, numbers and underscores.
- Identifiers must **start** with a letter or underscore.
- Identifiers can **end** with any number of apostrophes (for Haskell-like or mathematical notation).

### Examples

Examples of **valid** identifiers:

```essence
a
my_2nd_var
x0'
_
__ab__c''
___'''
```

Examples of **invalid** identifiers:

```essence
2             $ refers to the integer 2 (use e.g. _2 or var2 instead)
8queens       $ cannot start with number
abc'def       $ apostrophe can only be at the end
my#var        $ cannot contain non-alphanumeric characters
hello-world   $ use hello_world instead
```

## BNF

```bnf
<Identifier> ::= `[a-zA-Z_][a-zA-Z0-9_]*'*`
```
