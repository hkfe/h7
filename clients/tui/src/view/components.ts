// The props of each view component, as data: the same as
// protocol/rust/src/view/components.json (a test checks), which the
// server checks a plugin's tree against. Until devtools/apigen generates
// both from apis/ui/View.d.luau (M1.2), they are written by hand.

/** What a prop holds. */
export type PropKind = "string" | "number" | "boolean" | "token" | "length" | "anim" | "keys" | "enum"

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
  "about": "The props of each view component, as data (design 6.2, 12.2). Written by hand from apis/ui/View.d.luau until devtools/apigen generates it (M1.2). clients/tui/src/view/components.ts holds the same data.",
  "version": 1,
  "types": [
    "string",
    "number",
    "boolean",
    "token",
    "length",
    "anim",
    "keys",
    "enum"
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
          "type": "token"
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
    }
  }
}

/** The components of the schemas. */
export const COMPONENT_NAMES: readonly string[] = Object.keys(SCHEMA.components)
