// What the TUI shows when the server ends the link for good (client parity,
// design section 4: a version mismatch is refused, never warned). The rule
// lives in @h7/client (design section 3: no logic in one client alone): the
// TUI keeps no list of fatal codes and adds no words of its own.

export { refusalText } from "@h7/client"
