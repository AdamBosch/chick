# chick-clip

Clipboard tools and history. Replaces: wl-clipboard, cliphist.

**Status:** not started

## Goal
Copy and paste from the command line, with optional history.

## Protocols
`ext-data-control-v1`

## Milestones
1. `chick-clip copy` and `chick-clip paste`, with MIME type selection
2. Primary selection
3. `chick-clip watch`: history daemon, with list, pick and delete commands (pairs with `chick-launch --dmenu`)

## Watch out for
- Clipboard contents belong to the process that copied them. `copy` must stay in the background until replaced.
- Never store entries offered with the `x-kde-passwordManagerHint` MIME type set to `secret`.
- History files must be readable only by the user, with a size limit.
- Pipes can block. Do not let a slow app hang the tool.

## Done when
It replaces `wl-copy` and `wl-paste` for text and images.
