// What the compiled JSX calls to make and change elements, on ./page.ts.

import { createRenderer } from "solid-js/universal"

import { append, Element, type Node, remove, Text } from "./page"

export const { render, effect, memo, createComponent, createElement, createTextNode, insertNode, insert, spread, setProp, mergeProps, use } = createRenderer<Node>({
  createElement: (tag) => new Element(tag),
  createTextNode: (text) => new Text(text),
  replaceText: (node, text) => void ((node as Text).data = text),
  isTextNode: (node) => node instanceof Text,
  setProperty: (node, name, value) => (node as Element).set(name, value),
  insertNode: (parent, node, before) => append(parent as Element, node, before),
  removeNode: (parent, node) => remove(parent as Element, node),
  getParentNode: (node) => node.parent ?? undefined,
  getFirstChild: (node) => (node instanceof Element ? node.children[0] : undefined),
  getNextSibling: (node) => {
    const all = node.parent?.children
    return all?.[all.indexOf(node) + 1]
  },
})
