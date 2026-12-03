import { describe, expect, test } from 'bun:test'
import * as TS from 'web-tree-sitter'
import { addLayerToSource, deleteLayerFromSource, parseKeymapText, renameLayerInSource, updateCombosInSource, updateLayerBindingsInSource } from '../src/lib/dt/keymap'
import { parseBehaviors } from '../src/lib/dt/behaviors'

const KEYMAP = `/ {
    behaviors {
        hm: homerow_mods {
            compatible = "zmk,behavior-hold-tap";
            #binding-cells = <2>;
            tapping-term-ms = <200>;
            bindings = <&kp>, <&kp>;
        };
    };

    combos {
        compatible = "zmk,combos";

        combo_esc {
            bindings = <&kp ESC>;
            key-positions = <0 1>;
        };
    };

    keymap {
        compatible = "zmk,keymap";

        default_layer {
            display-name = "default_layer";
            bindings = <&kp A  &kp B  &hm LSHFT C  &trans>;
        };

        nav {
            bindings = <&kp LEFT  &kp RIGHT  &trans  &trans>;
        };
    };
};
`

const NO_COMBOS = KEYMAP.replace(/    combos \{[\s\S]*?\n    \};\n\n/, '')

/** Count the trees the parser makes and the trees that are freed while `work` runs. */
function countTrees(work: () => void): { made: number; freed: number } {
  const parserProto = (TS as any).Parser.prototype
  const treeProto = (TS as any).Tree.prototype
  const { parse } = parserProto
  const freeTree = treeProto.delete
  let made = 0
  let freed = 0
  parserProto.parse = function (this: unknown, ...args: unknown[]) {
    const tree = parse.apply(this, args)
    if (tree) made++
    return tree
  }
  treeProto.delete = function (this: unknown) {
    freed++
    return freeTree.call(this)
  }
  try {
    work()
  } finally {
    parserProto.parse = parse
    treeProto.delete = freeTree
  }
  return { made, freed }
}

describe('devicetree trees', () => {
  // Every edit parses the file again. The trees were left to the garbage collector, which
  // cannot see the WASM memory they hold; that memory only grows.
  test('every tree the keymap and behaviors code parses is freed again', () => {
    const km = parseKeymapText(KEYMAP)
    expect(km.layers.map(l => l.name)).toEqual(['default_layer', 'nav'])
    expect(km.combos.map(c => c.name)).toEqual(['combo_esc'])
    expect(km.syntaxErrors).toEqual([])
    expect(NO_COMBOS).not.toContain('combos')

    const counts = countTrees(() => {
      parseKeymapText(KEYMAP)
      parseKeymapText('this is { not a devicetree')
      updateLayerBindingsInSource(KEYMAP, km.layers.map(l => ({ ...l, keys: l.keys.map(() => '&kp X') })))
      updateLayerBindingsInSource(KEYMAP, km.layers.map(l => ({ ...l, keys: [...l.keys, '&trans'] })))
      updateCombosInSource(KEYMAP, [...km.combos, { name: 'combo_tab', bindings: '&kp TAB', keyPositions: [1, 2] }])
      updateCombosInSource(KEYMAP, [])
      updateCombosInSource(NO_COMBOS, [{ name: 'combo_tab', bindings: '&kp TAB', keyPositions: [1, 2] }])
      updateCombosInSource(NO_COMBOS, [])
      addLayerToSource(KEYMAP, 'extra', 4)
      renameLayerInSource(KEYMAP, 'default_layer', 'base')
      renameLayerInSource(KEYMAP, 'no_such_layer', 'x')
      deleteLayerFromSource(KEYMAP, 'nav')
      deleteLayerFromSource(KEYMAP, 'no_such_layer')
      parseBehaviors(KEYMAP)
      parseBehaviors('')
    })
    expect(counts.made).toBe(15)
    expect(counts.freed).toBe(counts.made)
  })

  test('what an edit needs from the tree is copied out before the tree is freed', () => {
    // These read positions of the keymap and combos nodes after the parse has returned.
    const added = addLayerToSource(KEYMAP, 'extra', 2)
    expect(parseKeymapText(added).layers.map(l => l.name)).toEqual(['default_layer', 'nav', 'extra'])
    const withCombo = updateCombosInSource(NO_COMBOS, [{ name: 'combo_tab', bindings: '&kp TAB', keyPositions: [1, 2] }])
    expect(parseKeymapText(withCombo).combos).toEqual([{ name: 'combo_tab', bindings: '&kp TAB', keyPositions: [1, 2], layers: undefined }])
    const appended = updateCombosInSource(KEYMAP, [{ name: 'combo_esc', bindings: '&kp ESC', keyPositions: [0, 1] }, { name: 'combo_tab', bindings: '&kp TAB', keyPositions: [1, 2] }])
    expect(parseKeymapText(appended).combos.map(c => c.name)).toEqual(['combo_esc', 'combo_tab'])
    expect(parseBehaviors(KEYMAP).behaviors.map(b => b.label)).toEqual(['hm'])
  })
})
