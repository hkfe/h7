// The props of each view component, as data: the same as
// protocol/rust/src/view/components.json (a test checks), which the
// server checks a plugin's tree against. Until devtools/apigen generates
// both from apis/ui/View.d.luau (M1.2), they are written by hand.

/** What a prop holds. */
export type PropKind = "string" | "number" | "boolean" | "token" | "length" | "anim" | "keys" | "enum" | "items" | "open" | "columns" | "rows" | "tabs" | "options"

export interface PropSpec {
  type: PropKind
  required?: boolean
  values?: string[]
}

export interface ComponentSpec {
  children: boolean
  props: Record<string, PropSpec>
}

export interface Schema {
  about: string
  version: number
  types: PropKind[]
  common: Record<string, PropSpec>
  components: Record<string, ComponentSpec>
}

export const SCHEMA: Schema = {
  "about": "The props of each view component, as data (design 6.2, 12.2). Written by hand from apis/ui/View.d.luau until devtools/apigen generates it (M1.2). clients/tui/src/view/components.ts holds the same data. The wire shape of the collections differs from the Luau sketch on purpose: a Tree's Nodes (Content, nested Children) go flat as items in order with a depth, their contents as children; a Tabs' Content is its first child (clients/tui/src/view/collections.ts). A Form's Fields are its children; its OnSubmit is a submit event and its OnCancel a key event esc, sent only when its cancel is true, which apigen sets when OnCancel is given (clients/tui/src/view/forms.ts). apigen must keep this mapping.",
  "version": 1,
  "types": [
    "string",
    "number",
    "boolean",
    "token",
    "length",
    "anim",
    "keys",
    "enum",
    "items",
    "open",
    "columns",
    "rows",
    "tabs",
    "options"
  ],
  "common": {
    "visible": {
      "type": "boolean"
    },
    "width": {
      "type": "length"
    },
    "height": {
      "type": "length"
    },
    "grow": {
      "type": "number"
    },
    "fallback": {
      "type": "string"
    }
  },
  "components": {
    "Text": {
      "children": false,
      "props": {
        "text": {
          "type": "string",
          "required": true
        },
        "color": {
          "type": "token"
        },
        "bg": {
          "type": "token"
        },
        "bold": {
          "type": "boolean"
        },
        "dim": {
          "type": "boolean"
        },
        "italic": {
          "type": "boolean"
        },
        "underline": {
          "type": "boolean"
        },
        "anim": {
          "type": "anim"
        },
        "overflow": {
          "type": "enum",
          "values": [
            "wrap",
            "clip",
            "ellipsis"
          ]
        }
      }
    },
    "Row": {
      "children": true,
      "props": {
        "gap": {
          "type": "number"
        },
        "align": {
          "type": "enum",
          "values": [
            "start",
            "center",
            "end"
          ]
        }
      }
    },
    "Column": {
      "children": true,
      "props": {
        "gap": {
          "type": "number"
        },
        "align": {
          "type": "enum",
          "values": [
            "start",
            "center",
            "end"
          ]
        }
      }
    },
    "Stack": {
      "children": true,
      "props": {
        "gap": {
          "type": "number"
        },
        "align": {
          "type": "enum",
          "values": [
            "start",
            "center",
            "end"
          ]
        }
      }
    },
    "Box": {
      "children": true,
      "props": {
        "title": {
          "type": "string"
        },
        "right": {
          "type": "string"
        },
        "footer": {
          "type": "string"
        },
        "border": {
          "type": "enum",
          "values": [
            "round",
            "single",
            "none"
          ]
        },
        "border_color": {
          "type": "token"
        },
        "bg": {
          "type": "token"
        },
        "padding": {
          "type": "number"
        }
      }
    },
    "Spacer": {
      "children": false,
      "props": {}
    },
    "Badge": {
      "children": false,
      "props": {
        "text": {
          "type": "string",
          "required": true
        },
        "color": {
          "type": "token"
        },
        "bg": {
          "type": "token"
        }
      }
    },
    "KeyHint": {
      "children": false,
      "props": {
        "keys": {
          "type": "keys",
          "required": true
        }
      }
    },
    "Time": {
      "children": false,
      "props": {
        "at_ms": {
          "type": "number",
          "required": true
        },
        "format": {
          "type": "enum",
          "values": [
            "ago",
            "elapsed",
            "clock"
          ]
        },
        "color": {
          "type": "token"
        },
        "bg": {
          "type": "token"
        },
        "bold": {
          "type": "boolean"
        },
        "dim": {
          "type": "boolean"
        },
        "italic": {
          "type": "boolean"
        },
        "underline": {
          "type": "boolean"
        },
        "anim": {
          "type": "anim"
        }
      }
    },
    "Spinner": {
      "children": false,
      "props": {
        "preset": {
          "type": "anim"
        },
        "color": {
          "type": "token"
        },
        "spinning": {
          "type": "boolean"
        }
      }
    },
    "Progress": {
      "children": false,
      "props": {
        "progress": {
          "type": "number",
          "required": true
        },
        "color": {
          "type": "token"
        },
        "track": {
          "type": "token"
        },
        "label": {
          "type": "string"
        }
      }
    },
    "List": {
      "children": true,
      "props": {
        "items": {
          "type": "items",
          "required": true
        },
        "selected": {
          "type": "string"
        },
        "empty": {
          "type": "string"
        }
      }
    },
    "Table": {
      "children": true,
      "props": {
        "columns": {
          "type": "columns",
          "required": true
        },
        "rows": {
          "type": "rows",
          "required": true
        },
        "selected": {
          "type": "string"
        },
        "header": {
          "type": "boolean"
        },
        "empty": {
          "type": "string"
        }
      }
    },
    "Tree": {
      "children": true,
      "props": {
        "items": {
          "type": "items",
          "required": true
        },
        "open": {
          "type": "open"
        },
        "selected": {
          "type": "string"
        }
      }
    },
    "Tabs": {
      "children": true,
      "props": {
        "tabs": {
          "type": "tabs",
          "required": true
        },
        "selected": {
          "type": "string",
          "required": true
        }
      }
    },
    "Markdown": {
      "children": false,
      "props": {
        "text": {
          "type": "string",
          "required": true
        }
      }
    },
    "Code": {
      "children": false,
      "props": {
        "text": {
          "type": "string",
          "required": true
        },
        "language": {
          "type": "string"
        },
        "line_numbers": {
          "type": "boolean"
        },
        "start_line": {
          "type": "number"
        }
      }
    },
    "Diff": {
      "children": false,
      "props": {
        "patch": {
          "type": "string",
          "required": true
        },
        "path": {
          "type": "string"
        },
        "context": {
          "type": "number"
        }
      }
    },
    "Form": {
      "children": true,
      "props": {
        "submit_label": {
          "type": "string"
        },
        "cancel": {
          "type": "boolean"
        }
      }
    },
    "TextField": {
      "children": false,
      "props": {
        "label": {
          "type": "string",
          "required": true
        },
        "help": {
          "type": "string"
        },
        "error": {
          "type": "string"
        },
        "value": {
          "type": "string",
          "required": true
        },
        "placeholder": {
          "type": "string"
        },
        "multiline": {
          "type": "boolean"
        }
      }
    },
    "NumberField": {
      "children": false,
      "props": {
        "label": {
          "type": "string",
          "required": true
        },
        "help": {
          "type": "string"
        },
        "error": {
          "type": "string"
        },
        "value": {
          "type": "number",
          "required": true
        },
        "min": {
          "type": "number"
        },
        "max": {
          "type": "number"
        },
        "step": {
          "type": "number"
        }
      }
    },
    "Toggle": {
      "children": false,
      "props": {
        "label": {
          "type": "string",
          "required": true
        },
        "help": {
          "type": "string"
        },
        "error": {
          "type": "string"
        },
        "value": {
          "type": "boolean",
          "required": true
        }
      }
    },
    "Select": {
      "children": false,
      "props": {
        "label": {
          "type": "string",
          "required": true
        },
        "help": {
          "type": "string"
        },
        "error": {
          "type": "string"
        },
        "value": {
          "type": "string",
          "required": true
        },
        "options": {
          "type": "options",
          "required": true
        }
      }
    }
  }
}

/** The components of the schemas. */
export const COMPONENT_NAMES: readonly string[] = Object.keys(SCHEMA.components)

/** The required props of each component. */
const REQUIRED: ReadonlyMap<string, readonly string[]> = new Map(
  Object.entries(SCHEMA.components).map(([name, c]) => [
    name,
    Object.entries(c.props)
      .filter(([, spec]) => spec.required)
      .map(([prop]) => prop),
  ]),
)

/**
 * What a node of component `t` with props `p` is drawn as: `t`, or `""`
 * for its fallback text, when `t` is not in the schemas, not in `known`
 * (what the client declared), or a required prop is missing.
 */
export function drawnAs(t: string, p: Record<string, unknown>, known: ReadonlySet<string>): string {
  if (!Object.hasOwn(SCHEMA.components, t) || !known.has(t)) return ""
  return (REQUIRED.get(t) ?? []).every((k) => p[k] !== undefined && p[k] !== null) ? t : ""
}
