# Avatars

The pictures listeners pick for themselves in rooms. Each folder is a set: its avatars, and a
`set.toml` that names it and says who made it and under which license.

```toml
title = "Pandas"
creator = "Your name"
license = "CC0-1.0"
source = "https://where.it.comes.from/"
```

Add a set of your own in any style, or a single avatar as a set of one. Avatars are square SVG,
PNG or JPEG files; the file's name, without its extension, is the avatar's name. Rufin ships every
avatar to everyone, so its license has to let anyone share it: CC0 is simplest.

A room tells its members only an avatar's set and name, such as `lorelei/amber`. A Rufin that
does not have that avatar yet shows the listener's initials instead, so renaming or removing
an avatar changes what older rooms show: add new ones rather than replacing them.
