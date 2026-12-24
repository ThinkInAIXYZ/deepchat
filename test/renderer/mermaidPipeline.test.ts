import { describe, expect, it } from 'vitest'
import { renderMermaidDiagram } from '../../apps/desktop-nsh/src/features/mermaid/mermaidPipeline'

function decodeSvg(dataUri: string): string {
  const prefix = 'data:image/svg+xml;utf8,'
  expect(dataUri.startsWith(prefix)).toBe(true)
  return decodeURIComponent(dataUri.slice(prefix.length))
}

function getRect(svg: string, attrName: string, attrValue: string) {
  const re = new RegExp(
    `<g ${attrName}="${attrValue.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}"><title>[^<]*</title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"`
  )
  const match = svg.match(re)
  expect(match, `expected rect for ${attrName}="${attrValue}"`).not.toBeNull()
  return {
    x: Number(match![1]),
    y: Number(match![2]),
    w: Number(match![3]),
    h: Number(match![4])
  }
}

describe('mermaidPipeline (R11-R15)', () => {
  describe('R11: ampersand handling in quoted/bracketed labels vs parallel links', () => {
    it('preserves & inside quoted node labels without splitting into bogus nodes/edges', () => {
      const res = renderMermaidDiagram('flowchart TD\nA["R&D"] --> B["Budget & Cost"]')
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(svg).toContain('>R&amp;D<')
      expect(svg).toContain('>Budget &amp; Cost<')
    })

    it('preserves & inside single-quoted and bracketed node labels', () => {
      const res = renderMermaidDiagram("flowchart TD\nA['Ops & QA'] --> B(Sales & Support)")
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(svg).toContain('>Ops &amp; QA<')
      expect(svg).toContain('>Sales &amp; Support<')
    })

    it('keeps top-level parallel & syntax working for fan-out and many-to-many edges', () => {
      const fanOut = renderMermaidDiagram('flowchart TD\nA --> B & C')
      expect(fanOut.supported).toBe(true)
      expect(fanOut.nodeCount).toBe(3)
      expect(fanOut.edgeCount).toBe(2)

      const manyToMany = renderMermaidDiagram('flowchart TD\nA & B --> C & D')
      expect(manyToMany.supported).toBe(true)
      expect(manyToMany.nodeCount).toBe(4)
      expect(manyToMany.edgeCount).toBe(4)

      const mixed = renderMermaidDiagram(
        'flowchart TD\nA["R&D"] & B["QA & Ops"] --> C["Ship & Run"]'
      )
      const svg = decodeSvg(mixed.dataUri)
      expect(mixed.supported).toBe(true)
      expect(mixed.nodeCount).toBe(3)
      expect(mixed.edgeCount).toBe(2)
      expect(svg).toContain('>R&amp;D<')
      expect(svg).toContain('>QA &amp; Ops<')
      expect(svg).toContain('>Ship &amp; Run<')
    })
  })

  describe('R12: arrows inside quoted/bracketed node labels', () => {
    it('does not treat arrows inside quoted node labels as real edge operators', () => {
      const res = renderMermaidDiagram('flowchart TD\nA["go --> here"] --> B')
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(svg).toContain('>go --&gt; here<')
      expect(svg).toContain('>B<')
    })

    it('handles standalone nodes whose labels contain arrows without failing to register the node', () => {
      const res = renderMermaidDiagram('flowchart TD\nA["go --> here"]')
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(1)
      expect(res.edgeCount).toBe(0)
      expect(svg).toContain('>go --&gt; here<')
    })

    it('preserves chained edges, pipe edge labels, inline edge labels, and brackets inside quotes', () => {
      const res = renderMermaidDiagram(
        'flowchart LR\nA["step [1] --> ok"] -->|yes| B["next -> 2"] -- done --> C'
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(2)
      expect(svg).toContain('>step [1] --&gt; ok<')
      expect(svg).toContain('>next -&gt; 2<')
      expect(svg).toContain('>yes<')
      expect(svg).toContain('>done<')
    })
  })

  describe('R13: sequenceDiagram participant and actor aliases', () => {
    it('renders declared display aliases while resolving messages by participant ID', () => {
      const res = renderMermaidDiagram(
        'sequenceDiagram\nparticipant A as Alice\nparticipant B as Bob\nA->>B: Hello'
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(svg).toContain('data-participant-id="A"')
      expect(svg).toContain('data-participant-id="B"')
      expect(svg).toContain('>Alice<')
      expect(svg).toContain('>Bob<')
      expect(svg).toContain('>Hello<')
      expect(svg).not.toContain('>A</text>')
      expect(svg).not.toContain('>B</text>')
    })

    it('supports actor aliases, quoted aliases, unaliased participants, and duplicate display names', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'actor U as "Alice Smith"',
          'participant W1 as Worker',
          'participant W2 as Worker',
          'participant DB',
          'U->>W1: Request',
          'W1-->>W2: Relay',
          'W2->>DB: Query'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(4)
      expect(res.edgeCount).toBe(3)
      expect(svg).toContain('>Alice Smith<')
      expect(svg).toContain('>DB<')
      expect(svg.match(/>Worker<\/text>/g)?.length).toBe(2)
    })
  })

  describe('R14: dedicated classDiagram parsing and UML rendering', () => {
    it('renders inheritance direction, class boxes, and member ownership for the R14 repro', () => {
      const res = renderMermaidDiagram('classDiagram\nAnimal <|-- Duck\nAnimal : +int age')
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(res.notice).toBeUndefined()
      expect(svg).toContain('data-class-id="Animal"')
      expect(svg).toContain('data-class-id="Duck"')
      expect(svg).toContain('>+int age<')
      expect(svg).toContain('marker-end="url(#uml-inherit)"')

      const animalBox = getRect(svg, 'data-class-id', 'Animal')
      const duckBox = getRect(svg, 'data-class-id', 'Duck')
      expect(animalBox.y).toBeLessThan(duckBox.y)
    })

    it('supports class blocks, stereotypes, UML operators, cardinalities, and labels', () => {
      const res = renderMermaidDiagram(
        [
          'classDiagram',
          'class Vehicle {',
          '  <<abstract>>',
          '  +String brand',
          '  +drive()',
          '}',
          'class Car {',
          '  +int doors',
          '}',
          'class Engine {',
          '  +int horsepower',
          '}',
          'Vehicle <|-- Car : extends',
          'Car "1" *-- "1" Engine : owns',
          'Driver ..> Car : uses'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(4)
      expect(res.edgeCount).toBe(3)
      expect(svg).toContain('&lt;&lt;abstract&gt;&gt;')
      expect(svg).toContain('>+String brand<')
      expect(svg).toContain('>+drive()<')
      expect(svg).toContain('>+int doors<')
      expect(svg).toContain('>+int horsepower<')
      expect(svg).toContain('url(#uml-inherit)')
      expect(svg).toContain('url(#uml-comp)')
      expect(svg).toContain('url(#uml-arrow)')
      expect(svg).toContain('>extends<')
      expect(svg).toContain('>owns<')
      expect(svg).toContain('>uses<')
    })

    it('returns supported=false with notice instead of silently succeeding on unparseable classDiagram', () => {
      const res = renderMermaidDiagram('classDiagram\n@@@ totally invalid syntax ???')

      expect(res.supported).toBe(false)
      expect(res.nodeCount).toBe(0)
      expect(res.edgeCount).toBe(0)
      expect(res.notice).toBeTruthy()
    })
  })

  describe('R15: flowchart subgraph boundaries and titles', () => {
    it('draws Foo container around A and B while keeping C clearly outside', () => {
      const res = renderMermaidDiagram('flowchart LR\nsubgraph Foo\nA-->B\nend\nB-->C')
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(2)
      expect(svg).toContain('data-subgraph="Foo"')
      expect(svg).toContain('>Foo<')

      // Subgraph container must be drawn before edges and nodes
      expect(svg.indexOf('data-subgraph="Foo"')).toBeLessThan(svg.indexOf('marker-end="url(#arr)"'))
      expect(svg.indexOf('data-subgraph="Foo"')).toBeLessThan(svg.indexOf('data-node-id="A"'))

      const foo = getRect(svg, 'data-subgraph', 'Foo')
      const a = getRect(svg, 'data-node-id', 'A')
      const b = getRect(svg, 'data-node-id', 'B')
      const c = getRect(svg, 'data-node-id', 'C')

      // A and B are inside Foo
      expect(a.x).toBeGreaterThanOrEqual(foo.x)
      expect(a.x + a.w).toBeLessThanOrEqual(foo.x + foo.w)
      expect(a.y).toBeGreaterThanOrEqual(foo.y)
      expect(a.y + a.h).toBeLessThanOrEqual(foo.y + foo.h)

      expect(b.x).toBeGreaterThanOrEqual(foo.x)
      expect(b.x + b.w).toBeLessThanOrEqual(foo.x + foo.w)
      expect(b.y).toBeGreaterThanOrEqual(foo.y)
      expect(b.y + b.h).toBeLessThanOrEqual(foo.y + foo.h)

      // C is clearly outside Foo
      expect(c.x).toBeGreaterThan(foo.x + foo.w)

      // Subgraph header/border is not clipped
      expect(foo.x).toBeGreaterThanOrEqual(0)
      expect(foo.y).toBeGreaterThanOrEqual(36)
      expect(foo.x + foo.w).toBeLessThanOrEqual(res.width)
      expect(foo.y + foo.h).toBeLessThanOrEqual(res.height)
    })

    it('renders nested subgraphs and bracketed subgraph titles without clipping', () => {
      const res = renderMermaidDiagram(
        [
          'flowchart LR',
          'subgraph outer [Outer Cluster]',
          '  subgraph inner [Inner Service]',
          '    A --> B',
          '  end',
          '  B --> C',
          'end',
          'C --> D'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(4)
      expect(res.edgeCount).toBe(3)
      expect(svg).toContain('>Outer Cluster<')
      expect(svg).toContain('>Inner Service<')

      const outer = getRect(svg, 'data-subgraph', 'outer')
      const inner = getRect(svg, 'data-subgraph', 'inner')
      const c = getRect(svg, 'data-node-id', 'C')
      const d = getRect(svg, 'data-node-id', 'D')

      // Inner sits strictly inside Outer
      expect(inner.x).toBeGreaterThan(outer.x)
      expect(inner.y).toBeGreaterThan(outer.y)
      expect(inner.x + inner.w).toBeLessThan(outer.x + outer.w)
      expect(inner.y + inner.h).toBeLessThan(outer.y + outer.h)

      // C is inside Outer but outside Inner; D is outside Outer
      expect(c.x).toBeGreaterThan(inner.x + inner.w)
      expect(c.x + c.w).toBeLessThanOrEqual(outer.x + outer.w)
      expect(d.x).toBeGreaterThan(outer.x + outer.w)

      // No clipping against SVG bounds
      expect(outer.x).toBeGreaterThanOrEqual(0)
      expect(outer.y).toBeGreaterThanOrEqual(36)
      expect(outer.x + outer.w).toBeLessThanOrEqual(res.width)
      expect(outer.y + outer.h).toBeLessThanOrEqual(res.height)
    })
  })
})

function sampleSvgPathPoints(d: string): Array<{ x: number; y: number }> {
  const tokens = d.match(/[MLQC]|-?\d+(?:\.\d+)?/g) ?? []
  const pts: Array<{ x: number; y: number }> = []
  let i = 0
  let cx = 0
  let cy = 0

  while (i < tokens.length) {
    const cmd = tokens[i]
    i += 1
    if (cmd === 'M') {
      cx = Number(tokens[i])
      cy = Number(tokens[i + 1])
      i += 2
      pts.push({ x: cx, y: cy })
    } else if (cmd === 'L') {
      const nx = Number(tokens[i])
      const ny = Number(tokens[i + 1])
      i += 2
      const steps = 16
      for (let s = 1; s <= steps; s += 1) {
        const t = s / steps
        pts.push({ x: cx + (nx - cx) * t, y: cy + (ny - cy) * t })
      }
      cx = nx
      cy = ny
    } else if (cmd === 'Q') {
      const qx = Number(tokens[i])
      const qy = Number(tokens[i + 1])
      const nx = Number(tokens[i + 2])
      const ny = Number(tokens[i + 3])
      i += 4
      const steps = 16
      for (let s = 1; s <= steps; s += 1) {
        const t = s / steps
        const mt = 1 - t
        pts.push({
          x: mt * mt * cx + 2 * mt * t * qx + t * t * nx,
          y: mt * mt * cy + 2 * mt * t * qy + t * t * ny
        })
      }
      cx = nx
      cy = ny
    } else if (cmd === 'C') {
      const x1 = Number(tokens[i])
      const y1 = Number(tokens[i + 1])
      const x2 = Number(tokens[i + 2])
      const y2 = Number(tokens[i + 3])
      const nx = Number(tokens[i + 4])
      const ny = Number(tokens[i + 5])
      i += 6
      const steps = 16
      for (let s = 1; s <= steps; s += 1) {
        const t = s / steps
        const mt = 1 - t
        pts.push({
          x: mt * mt * mt * cx + 3 * mt * mt * t * x1 + 3 * mt * t * t * x2 + t * t * t * nx,
          y: mt * mt * mt * cy + 3 * mt * mt * t * y1 + 3 * mt * t * t * y2 + t * t * t * ny
        })
      }
      cx = nx
      cy = ny
    }
  }
  return pts
}

function getEdgePath(svg: string, from: string, to: string): { d: string; routed: string } {
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const re = new RegExp(
    `<path data-edge-from="${esc(from)}" data-edge-to="${esc(to)}" data-edge-routed="([^"]+)" d="([^"]+)"`
  )
  const match = svg.match(re)
  expect(match, `expected edge path ${from} -> ${to}`).not.toBeNull()
  return { routed: match![1], d: match![2] }
}

describe('mermaidPipeline (S05-S08)', () => {
  describe('S05: sequenceDiagram conditional fragments', () => {
    it('renders alt/else container, header tag, branch labels, and dashed divider for the S05 repro', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'alt Accepted',
          'A->>B: Proceed',
          'else Rejected',
          'B-->>A: Stop',
          'end'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()

      expect(svg).toContain('data-fragment-kind="alt"')
      expect(svg).toContain('>alt<')
      expect(svg).toContain('>[Accepted]<')
      expect(svg).toContain('data-fragment-divider="else"')
      expect(svg).toContain('>[Rejected]<')
      expect(svg).toContain('>Proceed<')
      expect(svg).toContain('>Stop<')

      const fragMatch = svg.match(
        /<g data-fragment-id="frag_0" data-fragment-kind="alt"><title>[^<]*<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )
      expect(fragMatch).not.toBeNull()
      const frag = {
        x: Number(fragMatch![1]),
        y: Number(fragMatch![2]),
        w: Number(fragMatch![3]),
        h: Number(fragMatch![4])
      }

      const acceptedY = Number(svg.match(/y="([^"]+)"[^>]*>\[Accepted\]</)?.[1])
      const proceedY = Number(
        svg.match(
          /data-message-from="A" data-message-to="B"><title>Proceed<\/title><line[^>]*y1="([^"]+)"/
        )?.[1]
      )
      const dividerY = Number(svg.match(/data-fragment-divider="else"[^>]*y1="([^"]+)"/)?.[1])
      const rejectedY = Number(svg.match(/y="([^"]+)"[^>]*>\[Rejected\]</)?.[1])
      const stopY = Number(
        svg.match(
          /data-message-from="B" data-message-to="A"><title>Stop<\/title><line[^>]*y1="([^"]+)"/
        )?.[1]
      )

      // Strict non-overlapping top-to-bottom order inside the alt container
      expect(frag.y).toBeLessThan(acceptedY)
      expect(acceptedY + 12).toBeLessThan(proceedY)
      expect(proceedY).toBeLessThan(dividerY)
      expect(dividerY).toBeLessThan(rejectedY)
      expect(rejectedY + 12).toBeLessThan(stopY)
      expect(stopY).toBeLessThan(frag.y + frag.h)
      expect(frag.x).toBeGreaterThanOrEqual(0)
      expect(frag.x + frag.w).toBeLessThanOrEqual(res.width)
      expect(frag.y + frag.h).toBeLessThanOrEqual(res.height)
    })

    it('supports nested fragments and par/and, critical/option, opt, break, rect blocks', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'loop Retry',
          '  alt Ok',
          '    A->>B: Go',
          '  else Fail',
          '    B-->>A: Backoff',
          '  end',
          'end',
          'par Notify',
          '  A->>B: Email',
          'and',
          '  A->>C: SMS',
          'end',
          'critical Charge',
          '  A->>B: Pay',
          'option Timeout',
          '  B-->>A: Retry',
          'end',
          'opt Audit',
          '  A->>C: Log',
          'end'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(7)
      expect(res.notice).toBeUndefined()
      expect(svg).toContain('data-fragment-kind="loop"')
      expect(svg).toContain('data-fragment-kind="alt"')
      expect(svg).toContain('data-fragment-kind="par"')
      expect(svg).toContain('data-fragment-divider="and"')
      expect(svg).toContain('data-fragment-kind="critical"')
      expect(svg).toContain('data-fragment-divider="option"')
      expect(svg).toContain('data-fragment-kind="opt"')

      const loopRect = svg.match(
        /data-fragment-id="frag_0" data-fragment-kind="loop"><title>[^<]*<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!
      const altRect = svg.match(
        /data-fragment-id="frag_1" data-fragment-kind="alt"><title>[^<]*<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!
      expect(Number(altRect[1])).toBeGreaterThan(Number(loopRect[1]))
      expect(Number(altRect[2])).toBeGreaterThan(Number(loopRect[2]))
      expect(Number(altRect[1]) + Number(altRect[3])).toBeLessThan(
        Number(loopRect[1]) + Number(loopRect[3])
      )
      expect(Number(altRect[2]) + Number(altRect[4])).toBeLessThan(
        Number(loopRect[2]) + Number(loopRect[4])
      )
    })

    it('returns supported=false with explicit notice on unclosed, mismatched, or empty fragments', () => {
      const unclosed = renderMermaidDiagram('sequenceDiagram\nalt Accepted\nA->>B: Proceed')
      expect(unclosed.supported).toBe(false)
      expect(unclosed.notice).toBeTruthy()

      const orphanElse = renderMermaidDiagram('sequenceDiagram\nelse Nope\nA->>B: Proceed')
      expect(orphanElse.supported).toBe(false)
      expect(orphanElse.notice).toBeTruthy()

      const emptyFrag = renderMermaidDiagram('sequenceDiagram\nalt Empty\nend')
      expect(emptyFrag.supported).toBe(false)
      expect(emptyFrag.notice).toBeTruthy()
    })
  })

  describe('S06: sequenceDiagram Notes', () => {
    it('renders Note over A,B in chronological Y order spanning both lifelines for the S06 repro', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'A->>B: Send',
          'Note over A,B: Confirm identity',
          'B->>A: Received'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()
      expect(svg).toContain('data-note-placement="over" data-note-targets="A,B"')
      expect(svg).toContain('>Confirm identity<')

      const partA = getRect(svg, 'data-participant-id', 'A')
      const partB = getRect(svg, 'data-participant-id', 'B')
      const lifelineA = partA.x + partA.w / 2
      const lifelineB = partB.x + partB.w / 2

      const noteMatch = svg.match(
        /data-note-placement="over" data-note-targets="A,B"><title>Confirm identity<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )
      expect(noteMatch).not.toBeNull()
      const note = {
        x: Number(noteMatch![1]),
        y: Number(noteMatch![2]),
        w: Number(noteMatch![3]),
        h: Number(noteMatch![4])
      }

      const sendY = Number(
        svg.match(
          /data-message-from="A" data-message-to="B"><title>Send<\/title><line[^>]*y1="([^"]+)"/
        )?.[1]
      )
      const receivedY = Number(
        svg.match(
          /data-message-from="B" data-message-to="A"><title>Received<\/title><line[^>]*y1="([^"]+)"/
        )?.[1]
      )

      // Chronologically between Send and Received
      expect(note.y).toBeGreaterThan(sendY)
      expect(note.y + note.h).toBeLessThan(receivedY)

      // Spans cleanly across participant A and B lifelines
      expect(note.x).toBeLessThan(lifelineA)
      expect(note.x + note.w).toBeGreaterThan(lifelineB)
    })

    it('supports left/right/single-over notes, auto-registration, <br/> line breaks, and notes inside fragments without clipping', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'Note left of A: Before first',
          'alt Verified',
          '  A->>B: Handshake',
          '  Note over A,B: Line 1<br/>Line 2',
          'end',
          'Note right of B: After B',
          'Note over C: Auto registered'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(1)
      expect(svg).toContain('data-participant-id="C"')
      expect(svg).toContain('>Line 1</tspan>')
      expect(svg).toContain('>Line 2</tspan>')

      const leftNoteMatch = svg.match(
        /data-note-placement="left" data-note-targets="A"><title>Before first<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!
      const rightNoteMatch = svg.match(
        /data-note-placement="right" data-note-targets="B"><title>After B<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!
      const overNoteMatch = svg.match(
        /data-note-placement="over" data-note-targets="A,B"><title>Line 1&lt;br\/&gt;Line 2<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!
      const fragMatch = svg.match(
        /data-fragment-id="frag_0" data-fragment-kind="alt"><title>[^<]*<\/title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!

      // Left-of-first and right-of-last notes are never clipped
      expect(Number(leftNoteMatch[1])).toBeGreaterThanOrEqual(2)
      expect(Number(rightNoteMatch[1]) + Number(rightNoteMatch[3])).toBeLessThanOrEqual(
        res.width - 2
      )

      // Note inside alt fragment sits strictly inside fragment bounding box
      expect(Number(overNoteMatch[1])).toBeGreaterThan(Number(fragMatch[1]))
      expect(Number(overNoteMatch[2])).toBeGreaterThan(Number(fragMatch[2]))
      expect(Number(overNoteMatch[1]) + Number(overNoteMatch[3])).toBeLessThan(
        Number(fragMatch[1]) + Number(fragMatch[3])
      )
      expect(Number(overNoteMatch[2]) + Number(overNoteMatch[4])).toBeLessThan(
        Number(fragMatch[2]) + Number(fragMatch[4])
      )
    })
  })

  describe('S07: dedicated stateDiagram / stateDiagram-v2 parser & renderer', () => {
    it('separates start and end pseudo-states and parses transition labels cleanly for the S07 repro', () => {
      const res = renderMermaidDiagram(
        ['stateDiagram-v2', '[*] --> A', 'A --> B: pass', 'A --> C: fail', 'B --> [*]'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(5)
      expect(res.edgeCount).toBe(4)
      expect(res.notice).toBeUndefined()

      // Distinct start (filled circle) and end (bull's-eye double circle) pseudo-states
      const startMatch = svg.match(
        /<g data-state-id="([^"]+)" data-state-kind="start"><title>Start<\/title><circle cx="([^"]+)" cy="([^"]+)"/
      )
      const endMatch = svg.match(
        /<g data-state-id="([^"]+)" data-state-kind="end"><title>End<\/title><circle cx="([^"]+)" cy="([^"]+)"[^>]*\/><circle /
      )
      expect(startMatch).not.toBeNull()
      expect(endMatch).not.toBeNull()
      expect(startMatch![1]).not.toBe(endMatch![1])
      expect(Number(startMatch![3])).toBeLessThan(Number(endMatch![3]))

      // Exact state nodes and zero bogus "B: pass" / "C: fail" states
      expect(svg).toContain('data-state-id="A" data-state-kind="state"')
      expect(svg).toContain('data-state-id="B" data-state-kind="state"')
      expect(svg).toContain('data-state-id="C" data-state-kind="state"')
      expect(svg).not.toContain('B: pass')
      expect(svg).not.toContain('C: fail')

      // Exact reachability edges and transition labels
      expect(svg).toContain(`data-transition-from="${startMatch![1]}" data-transition-to="A"`)
      expect(svg).toContain('data-transition-from="A" data-transition-to="B"')
      expect(svg).toContain('data-transition-from="A" data-transition-to="C"')
      expect(svg).toContain(`data-transition-from="B" data-transition-to="${endMatch![1]}"`)
      expect(svg).toContain('>pass<')
      expect(svg).toContain('>fail<')
    })

    it('supports aliases, descriptions, direction LR, composite states, notes, and explicit fallback on invalid syntax', () => {
      const res = renderMermaidDiagram(
        [
          'stateDiagram',
          'direction LR',
          'state "Idle State" as Idle',
          'Idle : waiting for job',
          'state Active {',
          '  [*] --> Running',
          '  Running --> [*]',
          '}',
          '[*] --> Idle',
          'Idle --> Active : start',
          'Active --> [*]',
          'note right of Idle : ready'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.notice).toBeUndefined()
      expect(svg).toContain('>Idle State<')
      expect(svg).toContain('>waiting for job<')
      expect(svg).toContain('data-state-composite="Active"')
      expect(svg).toContain('data-state-note="Idle"')
      expect(svg).toContain('>ready<')
      expect(svg).toContain('>start<')

      const bad = renderMermaidDiagram('stateDiagram-v2\n@@@ invalid syntax')
      expect(bad.supported).toBe(false)
      expect(bad.notice).toBeTruthy()

      const unclosed = renderMermaidDiagram('stateDiagram-v2\nstate Active {\n[*] --> Running')
      expect(unclosed.supported).toBe(false)
      expect(unclosed.notice).toBeTruthy()
    })
  })

  describe('S08: flowchart back-edge and skip-edge outside-gutter routing', () => {
    it('routes C-->A strictly outside node B bounding box in flowchart TD without clipping', () => {
      const res = renderMermaidDiagram(['flowchart TD', 'A-->B', 'B-->C', 'C-->A'].join('\n'))
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(3)
      expect(res.notice).toBeUndefined()

      const a = getRect(svg, 'data-node-id', 'A')
      const b = getRect(svg, 'data-node-id', 'B')
      const c = getRect(svg, 'data-node-id', 'C')

      const ab = getEdgePath(svg, 'A', 'B')
      const bc = getEdgePath(svg, 'B', 'C')
      const ca = getEdgePath(svg, 'C', 'A')

      expect(ab.routed).toBe('direct')
      expect(bc.routed).toBe('direct')
      expect(ca.routed).toBe('gutter')

      const pts = sampleSvgPathPoints(ca.d)
      expect(pts.length).toBeGreaterThan(10)

      // Starts at C's right port and enters A's right port
      expect(pts[0].x).toBeCloseTo(c.x + c.w, 1)
      expect(pts[pts.length - 1].x).toBeCloseTo(a.x + a.w, 1)

      // Every sampled point on C-->A stays strictly outside node B's bounding box and inside viewBox
      for (const pt of pts) {
        const insideB =
          pt.x >= b.x - 2 && pt.x <= b.x + b.w + 2 && pt.y >= b.y - 2 && pt.y <= b.y + b.h + 2
        expect(insideB, `point (${pt.x}, ${pt.y}) collided with B`).toBe(false)
        expect(pt.x).toBeGreaterThanOrEqual(0)
        expect(pt.x).toBeLessThanOrEqual(res.width)
        expect(pt.y).toBeGreaterThanOrEqual(0)
        expect(pt.y).toBeLessThanOrEqual(res.height)
      }
      // Reaches clearly into the right gutter beyond B's right edge
      expect(Math.max(...pts.map((p) => p.x))).toBeGreaterThan(b.x + b.w + 20)
    })

    it('routes C-->A strictly outside node B bounding box in flowchart LR without clipping', () => {
      const res = renderMermaidDiagram(['flowchart LR', 'A-->B', 'B-->C', 'C-->A'].join('\n'))
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(3)

      const a = getRect(svg, 'data-node-id', 'A')
      const b = getRect(svg, 'data-node-id', 'B')
      const c = getRect(svg, 'data-node-id', 'C')

      expect(getEdgePath(svg, 'A', 'B').routed).toBe('direct')
      expect(getEdgePath(svg, 'B', 'C').routed).toBe('direct')
      const ca = getEdgePath(svg, 'C', 'A')
      expect(ca.routed).toBe('gutter')

      const pts = sampleSvgPathPoints(ca.d)
      expect(pts[0].y).toBeCloseTo(c.y + c.h, 1)
      expect(pts[pts.length - 1].y).toBeCloseTo(a.y + a.h, 1)

      for (const pt of pts) {
        const insideB =
          pt.x >= b.x - 2 && pt.x <= b.x + b.w + 2 && pt.y >= b.y - 2 && pt.y <= b.y + b.h + 2
        expect(insideB, `point (${pt.x}, ${pt.y}) collided with B`).toBe(false)
        expect(pt.x).toBeGreaterThanOrEqual(0)
        expect(pt.x).toBeLessThanOrEqual(res.width)
        expect(pt.y).toBeGreaterThanOrEqual(0)
        expect(pt.y).toBeLessThanOrEqual(res.height)
      }
      // Reaches clearly into the bottom gutter below B's bottom edge
      expect(Math.max(...pts.map((p) => p.y))).toBeGreaterThan(b.y + b.h + 20)
    })

    it('routes occluded skip-layer edges and progressive multi-back-edge lanes cleanly with expanded viewBox', () => {
      const skipRes = renderMermaidDiagram(
        ['flowchart TD', 'A-->B', 'B-->C', 'A-->|skip|C'].join('\n')
      )
      const skipSvg = decodeSvg(skipRes.dataUri)
      const skipB = getRect(skipSvg, 'data-node-id', 'B')
      const ac = getEdgePath(skipSvg, 'A', 'C')
      expect(ac.routed).toBe('gutter')
      for (const pt of sampleSvgPathPoints(ac.d)) {
        const insideB =
          pt.x >= skipB.x - 2 &&
          pt.x <= skipB.x + skipB.w + 2 &&
          pt.y >= skipB.y - 2 &&
          pt.y <= skipB.y + skipB.h + 2
        expect(insideB).toBe(false)
      }

      const multiRes = renderMermaidDiagram(
        [
          'flowchart TD',
          'Start-->A',
          'A-->B',
          'B-->C',
          'C-->|retry all|A',
          'C-->|retry b|B',
          'C-->End'
        ].join('\n')
      )
      const multiSvg = decodeSvg(multiRes.dataUri)
      const startBox = getRect(multiSvg, 'data-node-id', 'Start')
      const aBox = getRect(multiSvg, 'data-node-id', 'A')
      const bBox = getRect(multiSvg, 'data-node-id', 'B')
      const cBox = getRect(multiSvg, 'data-node-id', 'C')
      const endBox = getRect(multiSvg, 'data-node-id', 'End')

      // Cycle-safe topological ordering keeps Start -> A -> B -> C -> End top-to-bottom
      expect(startBox.y).toBeLessThan(aBox.y)
      expect(aBox.y).toBeLessThan(bBox.y)
      expect(bBox.y).toBeLessThan(cBox.y)
      expect(cBox.y).toBeLessThan(endBox.y)

      // Progressive distinct lanes for C-->B (inner) and C-->A (outer)
      const cbPts = sampleSvgPathPoints(getEdgePath(multiSvg, 'C', 'B').d)
      const caPts = sampleSvgPathPoints(getEdgePath(multiSvg, 'C', 'A').d)
      const cbMaxX = Math.max(...cbPts.map((p) => p.x))
      const caMaxX = Math.max(...caPts.map((p) => p.x))
      expect(cbMaxX).toBeGreaterThan(bBox.x + bBox.w)
      expect(caMaxX).toBeGreaterThan(cbMaxX + 20)
      expect(caMaxX).toBeLessThan(multiRes.width)
    })
  })
})

function getAllEdgePaths(
  svg: string,
  from: string,
  to: string
): Array<{ d: string; routed: string }> {
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const re = new RegExp(
    `<path data-edge-from="${esc(from)}" data-edge-to="${esc(to)}" data-edge-routed="([^"]+)" d="([^"]+)"`,
    'g'
  )
  const results: Array<{ d: string; routed: string }> = []
  let match: RegExpExecArray | null
  while ((match = re.exec(svg)) !== null) {
    results.push({ routed: match[1], d: match[2] })
  }
  return results
}

function getEdgeLabelRect(svg: string, label: string) {
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const re = new RegExp(
    `<g data-edge-label-from="[^"]+" data-edge-label-to="[^"]+"><title>${esc(label)}</title><rect x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"`
  )
  const match = svg.match(re)
  expect(match, `expected edge label rect for "${label}"`).not.toBeNull()
  return {
    x: Number(match![1]),
    y: Number(match![2]),
    w: Number(match![3]),
    h: Number(match![4])
  }
}

function rectsOverlap(
  a: { x: number; y: number; w: number; h: number },
  b: { x: number; y: number; w: number; h: number }
): boolean {
  return a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

function getNodeStyling(svg: string, nodeId: string) {
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const re = new RegExp(
    `<g data-node-id="${esc(nodeId)}"><title>[^<]*</title><(rect|polygon)([^>]*)\\/>\\s*<text([^>]*)>`
  )
  const match = svg.match(re)
  expect(match, `expected node element for "${nodeId}"`).not.toBeNull()
  const shapeAttrs = match![2]
  const textAttrs = match![3]
  const attr = (attrs: string, name: string) => attrs.match(new RegExp(`${name}="([^"]+)"`))?.[1]
  return {
    tag: match![1],
    fill: attr(shapeAttrs, 'fill'),
    stroke: attr(shapeAttrs, 'stroke'),
    strokeWidth: attr(shapeAttrs, 'stroke-width'),
    strokeDasharray: attr(shapeAttrs, 'stroke-dasharray'),
    textFill: attr(textAttrs, 'fill')
  }
}

describe('mermaidPipeline (T11-T14)', () => {
  describe('T11: parallel same-direction edges & labels do not overlap', () => {
    it('fans parallel curves and label boxes vertically apart in flowchart LR with zero overlap', () => {
      const res = renderMermaidDiagram(
        ['flowchart LR', 'A -->|active| B', 'A -->|paused| B'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()

      const paths = getAllEdgePaths(svg, 'A', 'B')
      expect(paths).toHaveLength(2)
      expect(paths[0].d).not.toBe(paths[1].d)

      const pts0 = sampleSvgPathPoints(paths[0].d)
      const pts1 = sampleSvgPathPoints(paths[1].d)
      const mid0 = pts0[Math.floor(pts0.length / 2)]
      const mid1 = pts1[Math.floor(pts1.length / 2)]
      expect(Math.abs(mid1.y - mid0.y)).toBeGreaterThanOrEqual(34)

      const activeRect = getEdgeLabelRect(svg, 'active')
      const pausedRect = getEdgeLabelRect(svg, 'paused')
      expect(rectsOverlap(activeRect, pausedRect)).toBe(false)

      // Each label rect is centered at the midpoint/apex of its own fanned curve
      expect(activeRect.x + activeRect.w / 2).toBeCloseTo(mid0.x, 1)
      expect(activeRect.y + activeRect.h / 2).toBeCloseTo(mid0.y, 1)
      expect(pausedRect.x + pausedRect.w / 2).toBeCloseTo(mid1.x, 1)
      expect(pausedRect.y + pausedRect.h / 2).toBeCloseTo(mid1.y, 1)

      // Zero clipping against SVG viewBox
      for (const r of [activeRect, pausedRect]) {
        expect(r.x).toBeGreaterThanOrEqual(0)
        expect(r.y).toBeGreaterThanOrEqual(36)
        expect(r.x + r.w).toBeLessThanOrEqual(res.width)
        expect(r.y + r.h).toBeLessThanOrEqual(res.height)
      }
    })

    it('fans parallel curves and label boxes horizontally apart in flowchart TD with zero overlap', () => {
      const res = renderMermaidDiagram(
        ['flowchart TD', 'A -->|active| B', 'A -->|paused| B'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()

      const paths = getAllEdgePaths(svg, 'A', 'B')
      expect(paths).toHaveLength(2)
      expect(paths[0].d).not.toBe(paths[1].d)

      const pts0 = sampleSvgPathPoints(paths[0].d)
      const pts1 = sampleSvgPathPoints(paths[1].d)
      const mid0 = pts0[Math.floor(pts0.length / 2)]
      const mid1 = pts1[Math.floor(pts1.length / 2)]
      expect(Math.abs(mid1.x - mid0.x)).toBeGreaterThanOrEqual(50)

      const activeRect = getEdgeLabelRect(svg, 'active')
      const pausedRect = getEdgeLabelRect(svg, 'paused')
      expect(rectsOverlap(activeRect, pausedRect)).toBe(false)

      expect(activeRect.x + activeRect.w / 2).toBeCloseTo(mid0.x, 1)
      expect(activeRect.y + activeRect.h / 2).toBeCloseTo(mid0.y, 1)
      expect(pausedRect.x + pausedRect.w / 2).toBeCloseTo(mid1.x, 1)
      expect(pausedRect.y + pausedRect.h / 2).toBeCloseTo(mid1.y, 1)

      for (const r of [activeRect, pausedRect]) {
        expect(r.x).toBeGreaterThanOrEqual(0)
        expect(r.y).toBeGreaterThanOrEqual(36)
        expect(r.x + r.w).toBeLessThanOrEqual(res.width)
        expect(r.y + r.h).toBeLessThanOrEqual(res.height)
      }
    })

    it('expands viewBox and prevents overlaps across 3+ wide parallel labels and bidirectional back-edges', () => {
      const tdRes = renderMermaidDiagram(
        [
          'flowchart TD',
          'A -->|waiting for review| B',
          'A -->|in progress now| B',
          'A -->|paused indefinitely| B'
        ].join('\n')
      )
      const tdSvg = decodeSvg(tdRes.dataUri)
      const tdRects = [
        getEdgeLabelRect(tdSvg, 'waiting for review'),
        getEdgeLabelRect(tdSvg, 'in progress now'),
        getEdgeLabelRect(tdSvg, 'paused indefinitely')
      ]
      for (let i = 0; i < tdRects.length; i += 1) {
        expect(tdRects[i].x).toBeGreaterThanOrEqual(0)
        expect(tdRects[i].x + tdRects[i].w).toBeLessThanOrEqual(tdRes.width)
        for (let j = i + 1; j < tdRects.length; j += 1) {
          expect(rectsOverlap(tdRects[i], tdRects[j])).toBe(false)
        }
      }

      const bidirRes = renderMermaidDiagram(
        ['flowchart LR', 'A -->|req| B', 'A -->|retry| B', 'B -->|res| A'].join('\n')
      )
      const bidirSvg = decodeSvg(bidirRes.dataUri)
      const bidirRects = [
        getEdgeLabelRect(bidirSvg, 'req'),
        getEdgeLabelRect(bidirSvg, 'retry'),
        getEdgeLabelRect(bidirSvg, 'res')
      ]
      for (let i = 0; i < bidirRects.length; i += 1) {
        expect(bidirRects[i].y).toBeGreaterThanOrEqual(36)
        expect(bidirRects[i].y + bidirRects[i].h).toBeLessThanOrEqual(bidirRes.height)
        for (let j = i + 1; j < bidirRects.length; j += 1) {
          expect(rectsOverlap(bidirRects[i], bidirRects[j])).toBe(false)
        }
      }
    })
  })

  describe('T12: sequenceDiagram cross-ended (-x/--x) and async/open (-)/--)) arrows', () => {
    it('renders distinct #seq-cross marker on -x and #seq-arrow on ->> for the T12 repro', () => {
      const res = renderMermaidDiagram(
        ['sequenceDiagram', 'A-xB: Failed', 'A->>B: Retry'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()

      expect(svg).toContain('<marker id="seq-arrow"')
      expect(svg).toContain('<marker id="seq-cross"')
      expect(svg).toContain('<marker id="seq-open"')

      const failedLine = svg.match(
        /data-message-from="A" data-message-to="B"><title>Failed<\/title><line([^>]*)\/>/
      )
      const retryLine = svg.match(
        /data-message-from="A" data-message-to="B"><title>Retry<\/title><line([^>]*)\/>/
      )
      expect(failedLine).not.toBeNull()
      expect(retryLine).not.toBeNull()

      expect(failedLine![1]).toContain('data-arrow-end="cross"')
      expect(failedLine![1]).toContain('marker-end="url(#seq-cross)"')
      expect(failedLine![1]).not.toContain('url(#seq-arrow)')

      expect(retryLine![1]).toContain('data-arrow-end="arrow"')
      expect(retryLine![1]).toContain('marker-end="url(#seq-arrow)"')
      expect(retryLine![1]).not.toContain('url(#seq-cross)')
    })

    it('supports --x, -), --), bidirectional <<-->>, and self-messages with cross ends', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'A--xB: DashedFail',
          'A-)B: AsyncSend',
          'B--)A: AsyncReply',
          'A<<-->>B: Sync',
          'A-xA: SelfFail'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.edgeCount).toBe(5)
      expect(res.notice).toBeUndefined()

      const dashedFail = svg.match(/<title>DashedFail<\/title><line([^>]*)\/>/)
      expect(dashedFail?.[1]).toContain('stroke-dasharray="5 3"')
      expect(dashedFail?.[1]).toContain('data-arrow-end="cross"')
      expect(dashedFail?.[1]).toContain('marker-end="url(#seq-cross)"')

      const asyncSend = svg.match(/<title>AsyncSend<\/title><line([^>]*)\/>/)
      expect(asyncSend?.[1]).toContain('data-arrow-end="open"')
      expect(asyncSend?.[1]).toContain('marker-end="url(#seq-open)"')

      const asyncReply = svg.match(/<title>AsyncReply<\/title><line([^>]*)\/>/)
      expect(asyncReply?.[1]).toContain('stroke-dasharray="5 3"')
      expect(asyncReply?.[1]).toContain('data-arrow-end="open"')
      expect(asyncReply?.[1]).toContain('marker-end="url(#seq-open)"')

      const sync = svg.match(/<title>Sync<\/title><line([^>]*)\/>/)
      expect(sync?.[1]).toContain('marker-start="url(#seq-arrow)"')
      expect(sync?.[1]).toContain('marker-end="url(#seq-arrow)"')

      const selfFail = svg.match(/<title>SelfFail<\/title><path([^>]*)\/>/)
      expect(selfFail?.[1]).toContain('data-arrow-end="cross"')
      expect(selfFail?.[1]).toContain('marker-end="url(#seq-cross)"')
    })
  })

  describe('T13: sequenceDiagram autonumber directive', () => {
    it('renders chronological step numbers 1 and 2 cleanly between lifelines for the T13 repro', () => {
      const res = renderMermaidDiagram(
        ['sequenceDiagram', 'autonumber', 'A->>B: Send', 'B-->>A: Reply'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()

      expect(svg).toContain('data-step-number="1" data-message-from="A" data-message-to="B"')
      expect(svg).toContain('data-step-number="2" data-message-from="B" data-message-to="A"')
      expect(svg).toContain('data-step-badge="1"')
      expect(svg).toContain('data-step-badge="2"')
      expect(svg).toContain('>1</text>')
      expect(svg).toContain('>2</text>')
      expect(svg).toContain('>Send<')
      expect(svg).toContain('>Reply<')

      const partA = getRect(svg, 'data-participant-id', 'A')
      const partB = getRect(svg, 'data-participant-id', 'B')
      const lifelineA = partA.x + partA.w / 2
      const lifelineB = partB.x + partB.w / 2

      const badge1 = svg.match(
        /<rect data-step-badge="1" x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/
      )!
      const sendLineY = Number(svg.match(/<title>Send<\/title><line[^>]*y1="([^"]+)"/)?.[1])
      expect(Number(badge1[1])).toBeGreaterThan(lifelineA)
      expect(Number(badge1[1]) + Number(badge1[3])).toBeLessThan(lifelineB)
      expect(Number(badge1[2]) + Number(badge1[4])).toBeLessThan(sendLineY)
    })

    it('omits step numbers when autonumber is not specified and supports custom start, step, and off', () => {
      const plain = renderMermaidDiagram(
        ['sequenceDiagram', 'A->>B: Send', 'B-->>A: Reply'].join('\n')
      )
      const plainSvg = decodeSvg(plain.dataUri)
      expect(plainSvg).not.toContain('data-step-number=')
      expect(plainSvg).not.toContain('data-step-badge=')

      const custom = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'autonumber 10 5',
          'A->>B: First',
          'autonumber off',
          'B-->>A: Silent',
          'autonumber',
          'A->>A: SelfStep'
        ].join('\n')
      )
      const customSvg = decodeSvg(custom.dataUri)
      expect(custom.supported).toBe(true)
      expect(custom.notice).toBeUndefined()
      expect(customSvg).toContain('data-step-number="10" data-message-from="A" data-message-to="B"')
      expect(customSvg).toContain('>10</text>')
      expect(customSvg).toContain(
        '<g data-message-from="B" data-message-to="A"><title>Silent</title>'
      )
      expect(customSvg).toContain('data-step-number="15" data-message-from="A" data-message-to="A"')
      expect(customSvg).toContain('>15</text>')
    })
  })

  describe('T14: flowchart style, classDef, and class color annotations', () => {
    it('applies distinct fills and readable contrasting text colors for the T14 repro', () => {
      const res = renderMermaidDiagram(
        ['flowchart LR', 'A --> B', 'style A fill:#f00', 'style B fill:#00f'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(res.notice).toBeUndefined()

      const styleA = getNodeStyling(svg, 'A')
      const styleB = getNodeStyling(svg, 'B')
      expect(styleA.fill).toBe('#f00')
      expect(styleB.fill).toBe('#00f')
      expect(styleA.fill).not.toBe(styleB.fill)
      expect(styleA.textFill).toBe('#ffffff')
      expect(styleB.textFill).toBe('#ffffff')
    })

    it('supports light-fill auto contrast, explicit color, classDef/class/::: shorthand, and diamond nodes', () => {
      const res = renderMermaidDiagram(
        [
          'flowchart LR',
          'A:::warn --> B{Check}',
          'B --> C',
          'classDef warn fill:#ff0,stroke:#333,stroke-width:2px,stroke-dasharray:5 5',
          'class B warn',
          'style B fill:#e0f2fe',
          'style C fill:rgb(0, 0, 128),color:#fde047,stroke:hsl(120, 100%, 25%)'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(2)

      const styleA = getNodeStyling(svg, 'A')
      expect(styleA.fill).toBe('#ff0')
      expect(styleA.stroke).toBe('#333')
      expect(styleA.strokeWidth).toBe('2px')
      expect(styleA.strokeDasharray).toBe('5 5')
      expect(styleA.textFill).toBe('#111827')

      // Inline style overrides classDef fill while keeping classDef stroke/dash on diamond node
      const styleB = getNodeStyling(svg, 'B')
      expect(styleB.tag).toBe('polygon')
      expect(styleB.fill).toBe('#e0f2fe')
      expect(styleB.stroke).toBe('#333')
      expect(styleB.strokeWidth).toBe('2px')
      expect(styleB.textFill).toBe('#111827')

      const styleC = getNodeStyling(svg, 'C')
      expect(styleC.fill).toBe('rgb(0, 0, 128)')
      expect(styleC.stroke).toBe('hsl(120, 100%, 25%)')
      expect(styleC.textFill).toBe('#fde047')
    })

    it('rejects unsafe CSS/SVG attribute injection values via strict allowlist sanitization', () => {
      const res = renderMermaidDiagram(
        [
          'flowchart LR',
          'A --> B',
          'style A fill:url(https://evil.example/x),stroke:expression(alert(1)),color:javascript:alert(1),stroke-width:99px,stroke-dasharray:bad',
          'style B fill:#f00" onload="alert(1)'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(svg).not.toContain('evil.example')
      expect(svg).not.toContain('expression(')
      expect(svg).not.toContain('javascript:')
      expect(svg).not.toContain('onload=')

      const styleA = getNodeStyling(svg, 'A')
      const styleB = getNodeStyling(svg, 'B')
      expect(styleA.fill).toBe('#f4f4f5')
      expect(styleA.stroke).toBe('#2563eb')
      expect(styleA.strokeWidth).toBe('1.4')
      expect(styleA.strokeDasharray).toBeUndefined()
      expect(styleB.fill).toBe('#f4f4f5')
    })
  })
})

function getFlowEdgeAttrs(svg: string, from: string, to: string): string {
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const re = new RegExp(`<path data-edge-from="${esc(from)}" data-edge-to="${esc(to)}"([^>]*)\\/>`)
  const match = svg.match(re)
  expect(match, `expected flow edge ${from} -> ${to}`).not.toBeNull()
  return match![1]
}

function getAllFlowEdgeAttrs(svg: string, from: string, to: string): string[] {
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const re = new RegExp(
    `<path data-edge-from="${esc(from)}" data-edge-to="${esc(to)}"([^>]*)\\/>`,
    'g'
  )
  const results: string[] = []
  let match: RegExpExecArray | null
  while ((match = re.exec(svg)) !== null) {
    results.push(match[1])
  }
  return results
}

function getActivationBars(svg: string): Array<{
  actor: string
  depth: number
  x: number
  y: number
  w: number
  h: number
}> {
  const re =
    /<rect class="mermaid-seq-activation" data-actor="([^"]+)" data-depth="([^"]+)" x="([^"]+)" y="([^"]+)" width="([^"]+)" height="([^"]+)"/g
  const bars: Array<{
    actor: string
    depth: number
    x: number
    y: number
    w: number
    h: number
  }> = []
  let match: RegExpExecArray | null
  while ((match = re.exec(svg)) !== null) {
    bars.push({
      actor: match[1],
      depth: Number(match[2]),
      x: Number(match[3]),
      y: Number(match[4]),
      w: Number(match[5]),
      h: Number(match[6])
    })
  }
  return bars
}

describe('mermaidPipeline (U10, V05, U11)', () => {
  describe('U10: flowchart bidirectional edges preserve both arrowheads', () => {
    it('renders both marker-start and marker-end for the U10 repro (A <--> B)', () => {
      const res = renderMermaidDiagram('flowchart LR\nA <--> B')
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(1)
      expect(res.notice).toBeUndefined()

      // Markers use universally supported orient="auto" with mirrored start arrow geometry
      expect(svg).toContain('<marker id="arr"')
      expect(svg).toContain('<marker id="arr-start"')
      expect(svg).toContain('orient="auto"')

      const attrs = getFlowEdgeAttrs(svg, 'A', 'B')
      expect(attrs).toContain('data-line-style="solid"')
      expect(attrs).toContain('data-arrow-start="arrow"')
      expect(attrs).toContain('data-arrow-end="arrow"')
      expect(attrs).toContain('marker-start="url(#arr-start)"')
      expect(attrs).toContain('marker-end="url(#arr)"')
    })

    it('supports dashed (<-.->), thick (<==>), circle (o--o), cross (x--x), and labeled bidirectional edges', () => {
      const res = renderMermaidDiagram(
        [
          'flowchart LR',
          'A <-.-> B',
          'B <==> C',
          'C <-->|sync| D',
          'D <-- duplex --> E',
          'E <-. pulse .-> F',
          'F <== heavy ==> G',
          'G o--o H',
          'H x--x I'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(9)
      expect(res.edgeCount).toBe(8)
      expect(res.notice).toBeUndefined()

      const ab = getFlowEdgeAttrs(svg, 'A', 'B')
      expect(ab).toContain('data-line-style="dashed"')
      expect(ab).toContain('stroke-dasharray="5 3"')
      expect(ab).toContain('marker-start="url(#arr-start)"')
      expect(ab).toContain('marker-end="url(#arr)"')

      const bc = getFlowEdgeAttrs(svg, 'B', 'C')
      expect(bc).toContain('data-line-style="thick"')
      expect(bc).toContain('stroke-width="2.6"')
      expect(bc).not.toContain('stroke-dasharray=')
      expect(bc).toContain('marker-start="url(#arr-start)"')
      expect(bc).toContain('marker-end="url(#arr)"')

      const cd = getFlowEdgeAttrs(svg, 'C', 'D')
      expect(cd).toContain('marker-start="url(#arr-start)"')
      expect(cd).toContain('marker-end="url(#arr)"')
      expect(svg).toContain('>sync<')

      const de = getFlowEdgeAttrs(svg, 'D', 'E')
      expect(de).toContain('data-line-style="solid"')
      expect(de).toContain('marker-start="url(#arr-start)"')
      expect(de).toContain('marker-end="url(#arr)"')
      expect(svg).toContain('>duplex<')

      const ef = getFlowEdgeAttrs(svg, 'E', 'F')
      expect(ef).toContain('data-line-style="dashed"')
      expect(ef).toContain('stroke-dasharray="5 3"')
      expect(ef).toContain('marker-start="url(#arr-start)"')
      expect(ef).toContain('marker-end="url(#arr)"')
      expect(svg).toContain('>pulse<')

      const fg = getFlowEdgeAttrs(svg, 'F', 'G')
      expect(fg).toContain('data-line-style="thick"')
      expect(fg).toContain('stroke-width="2.6"')
      expect(fg).toContain('marker-start="url(#arr-start)"')
      expect(fg).toContain('marker-end="url(#arr)"')
      expect(svg).toContain('>heavy<')

      const gh = getFlowEdgeAttrs(svg, 'G', 'H')
      expect(gh).toContain('data-arrow-start="circle"')
      expect(gh).toContain('data-arrow-end="circle"')
      expect(gh).toContain('marker-start="url(#flow-circle-start)"')
      expect(gh).toContain('marker-end="url(#flow-circle-end)"')

      const hi = getFlowEdgeAttrs(svg, 'H', 'I')
      expect(hi).toContain('data-arrow-start="cross"')
      expect(hi).toContain('data-arrow-end="cross"')
      expect(hi).toContain('marker-start="url(#flow-cross-start)"')
      expect(hi).toContain('marker-end="url(#flow-cross-end)"')
    })

    it('preserves bidirectional arrowheads across TD, RL, and BT layouts and parallel fanned edges', () => {
      const td = renderMermaidDiagram('flowchart TD\nA <--> B')
      const tdSvg = decodeSvg(td.dataUri)
      expect(getRect(tdSvg, 'data-node-id', 'A').y).toBeLessThan(
        getRect(tdSvg, 'data-node-id', 'B').y
      )
      const tdAttrs = getFlowEdgeAttrs(tdSvg, 'A', 'B')
      expect(tdAttrs).toContain('marker-start="url(#arr-start)"')
      expect(tdAttrs).toContain('marker-end="url(#arr)"')

      const rl = renderMermaidDiagram('flowchart RL\nA <--> B')
      const rlSvg = decodeSvg(rl.dataUri)
      expect(getRect(rlSvg, 'data-node-id', 'A').x).toBeGreaterThan(
        getRect(rlSvg, 'data-node-id', 'B').x
      )
      const rlAttrs = getFlowEdgeAttrs(rlSvg, 'A', 'B')
      expect(rlAttrs).toContain('marker-start="url(#arr-start)"')
      expect(rlAttrs).toContain('marker-end="url(#arr)"')

      const bt = renderMermaidDiagram('flowchart BT\nA <--> B')
      const btSvg = decodeSvg(bt.dataUri)
      expect(getRect(btSvg, 'data-node-id', 'A').y).toBeGreaterThan(
        getRect(btSvg, 'data-node-id', 'B').y
      )
      const btAttrs = getFlowEdgeAttrs(btSvg, 'A', 'B')
      expect(btAttrs).toContain('marker-start="url(#arr-start)"')
      expect(btAttrs).toContain('marker-end="url(#arr)"')

      const parallel = renderMermaidDiagram(
        ['flowchart LR', 'A -->|fwd| B', 'A <-->|both| B', 'A ---|link| B'].join('\n')
      )
      const parallelSvg = decodeSvg(parallel.dataUri)
      const all = getAllFlowEdgeAttrs(parallelSvg, 'A', 'B')
      expect(all).toHaveLength(3)
      expect(all[0]).not.toContain('marker-start=')
      expect(all[0]).toContain('marker-end="url(#arr)"')
      expect(all[1]).toContain('marker-start="url(#arr-start)"')
      expect(all[1]).toContain('marker-end="url(#arr)"')
      expect(all[2]).not.toContain('marker-start=')
      expect(all[2]).not.toContain('marker-end=')
      expect(
        rectsOverlap(getEdgeLabelRect(parallelSvg, 'fwd'), getEdgeLabelRect(parallelSvg, 'both'))
      ).toBe(false)
      expect(
        rectsOverlap(getEdgeLabelRect(parallelSvg, 'both'), getEdgeLabelRect(parallelSvg, 'link'))
      ).toBe(false)
    })
  })

  describe('V05: flowchart undirected edges emit zero arrowheads while preserving line styles', () => {
    it('emits zero marker-start and zero marker-end across solid, dashed, and thick undirected edges for the V05 repro', () => {
      const res = renderMermaidDiagram(['flowchart LR', 'A --- B', 'B -.- C', 'C === D'].join('\n'))
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(4)
      expect(res.edgeCount).toBe(3)
      expect(res.notice).toBeUndefined()

      expect(svg).not.toContain('marker-start=')
      expect(svg).not.toContain('marker-end=')

      const ab = getFlowEdgeAttrs(svg, 'A', 'B')
      expect(ab).toContain('data-line-style="solid"')
      expect(ab).toContain('stroke-width="1.4"')
      expect(ab).not.toContain('stroke-dasharray=')
      expect(ab).toContain('data-arrow-start="none"')
      expect(ab).toContain('data-arrow-end="none"')

      const bc = getFlowEdgeAttrs(svg, 'B', 'C')
      expect(bc).toContain('data-line-style="dashed"')
      expect(bc).toContain('stroke-width="1.4"')
      expect(bc).toContain('stroke-dasharray="5 3"')
      expect(bc).toContain('data-arrow-start="none"')
      expect(bc).toContain('data-arrow-end="none"')

      const cd = getFlowEdgeAttrs(svg, 'C', 'D')
      expect(cd).toContain('data-line-style="thick"')
      expect(cd).toContain('stroke-width="2.6"')
      expect(cd).not.toContain('stroke-dasharray=')
      expect(cd).toContain('data-arrow-start="none"')
      expect(cd).toContain('data-arrow-end="none"')
    })

    it('supports labeled undirected edges and extended dash/equal lengths with zero arrowheads', () => {
      const res = renderMermaidDiagram(
        [
          'flowchart LR',
          'A ---|rel| B',
          'B -- inline solid --- C',
          'C -. inline dash .- D',
          'D == inline thick === E',
          'E ---- F',
          'F -..- G',
          'G ==== H'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(8)
      expect(res.edgeCount).toBe(7)
      expect(res.notice).toBeUndefined()
      expect(svg).not.toContain('marker-start=')
      expect(svg).not.toContain('marker-end=')

      expect(svg).toContain('>rel<')
      expect(svg).toContain('>inline solid<')
      expect(svg).toContain('>inline dash<')
      expect(svg).toContain('>inline thick<')

      expect(getFlowEdgeAttrs(svg, 'A', 'B')).toContain('data-line-style="solid"')
      expect(getFlowEdgeAttrs(svg, 'B', 'C')).toContain('data-line-style="solid"')
      expect(getFlowEdgeAttrs(svg, 'C', 'D')).toContain('stroke-dasharray="5 3"')
      expect(getFlowEdgeAttrs(svg, 'D', 'E')).toContain('stroke-width="2.6"')
      expect(getFlowEdgeAttrs(svg, 'E', 'F')).toContain('data-line-style="solid"')
      expect(getFlowEdgeAttrs(svg, 'F', 'G')).toContain('stroke-dasharray="5 3"')
      expect(getFlowEdgeAttrs(svg, 'G', 'H')).toContain('stroke-width="2.6"')
    })

    it('distinguishes 0-arrow undirected, 1-arrow forward, 1-arrow reverse, and 2-arrow bidirectional edges without corrupting node IDs', () => {
      const res = renderMermaidDiagram(
        [
          'flowchart LR',
          'A --- B',
          'B --> C',
          'C <-- D',
          'D <--|rev| E',
          'E <-- back -- F',
          'F <-.- G',
          'G <== H',
          'H <--> I',
          'Foo-->orange',
          'o---Bar'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.edgeCount).toBe(10)
      expect(res.notice).toBeUndefined()

      // 0 arrowheads
      const ab = getFlowEdgeAttrs(svg, 'A', 'B')
      expect(ab).not.toContain('marker-start=')
      expect(ab).not.toContain('marker-end=')

      // 1 forward arrowhead
      const bc = getFlowEdgeAttrs(svg, 'B', 'C')
      expect(bc).not.toContain('marker-start=')
      expect(bc).toContain('marker-end="url(#arr)"')

      // 1 reverse arrowhead (plain, pipe-labeled, inline-labeled, dashed, thick)
      for (const [from, to, style] of [
        ['C', 'D', 'solid'],
        ['D', 'E', 'solid'],
        ['E', 'F', 'solid'],
        ['F', 'G', 'dashed'],
        ['G', 'H', 'thick']
      ] as const) {
        const attrs = getFlowEdgeAttrs(svg, from, to)
        expect(attrs).toContain(`data-line-style="${style}"`)
        expect(attrs).toContain('data-arrow-start="arrow"')
        expect(attrs).toContain('data-arrow-end="none"')
        expect(attrs).toContain('marker-start="url(#arr-start)"')
        expect(attrs).not.toContain('marker-end=')
      }
      expect(svg).toContain('>rev<')
      expect(svg).toContain('>back<')

      // 2 arrowheads
      const hi = getFlowEdgeAttrs(svg, 'H', 'I')
      expect(hi).toContain('marker-start="url(#arr-start)"')
      expect(hi).toContain('marker-end="url(#arr)"')

      // Node IDs containing o/x are never misread as circle/cross edge markers
      expect(svg).toContain('data-node-id="Foo"')
      expect(svg).toContain('data-node-id="orange"')
      expect(svg).toContain('data-node-id="o"')
      expect(svg).toContain('data-node-id="Bar"')
      expect(getFlowEdgeAttrs(svg, 'Foo', 'orange')).toContain('marker-end="url(#arr)"')
      expect(getFlowEdgeAttrs(svg, 'Foo', 'orange')).not.toContain('marker-start=')
      expect(getFlowEdgeAttrs(svg, 'o', 'Bar')).not.toContain('marker-start=')
      expect(getFlowEdgeAttrs(svg, 'o', 'Bar')).not.toContain('marker-end=')
    })
  })

  describe('U11: sequenceDiagram activation bars via activate/deactivate and +/- shorthand', () => {
    it('renders activation bar on B from job to done for the explicit U11 repro', () => {
      const res = renderMermaidDiagram(
        ['sequenceDiagram', 'A->>B: job', 'activate B', 'B-->>A: done', 'deactivate B'].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(2)
      expect(res.edgeCount).toBe(2)
      expect(res.notice).toBeUndefined()

      const bars = getActivationBars(svg)
      expect(bars).toHaveLength(1)
      const bar = bars[0]
      expect(bar.actor).toBe('B')
      expect(bar.depth).toBe(0)
      expect(bar.w).toBe(10)

      const partB = getRect(svg, 'data-participant-id', 'B')
      const lifelineB = partB.x + partB.w / 2
      expect(bar.x).toBeCloseTo(lifelineB - 5, 1)

      const jobLine = svg.match(
        /data-message-from="A" data-message-to="B"><title>job<\/title><line x1="([^"]+)" y1="([^"]+)" x2="([^"]+)" y2="([^"]+)"/
      )
      const doneLine = svg.match(
        /data-message-from="B" data-message-to="A"><title>done<\/title><line x1="([^"]+)" y1="([^"]+)" x2="([^"]+)" y2="([^"]+)"/
      )
      expect(jobLine).not.toBeNull()
      expect(doneLine).not.toBeNull()

      const jobY = Number(jobLine![2])
      const doneY = Number(doneLine![2])
      expect(bar.y).toBeCloseTo(jobY, 1)
      expect(bar.y + bar.h).toBeCloseTo(doneY, 1)
      expect(bar.h).toBeGreaterThan(20)

      // Arrows cleanly meet B's activation bar left edge
      expect(Number(jobLine![3])).toBeCloseTo(bar.x, 1)
      expect(Number(doneLine![1])).toBeCloseTo(bar.x, 1)

      // Painted after lifelines and before message arrows
      expect(svg.indexOf('stroke-dasharray="4 4"')).toBeLessThan(
        svg.indexOf('class="mermaid-seq-activation"')
      )
      expect(svg.indexOf('class="mermaid-seq-activation"')).toBeLessThan(
        svg.indexOf('data-message-from="A"')
      )
    })

    it('renders matching activation bar for +/- arrow shorthand (A->>+B / B-->>-A)', () => {
      const explicit = renderMermaidDiagram(
        ['sequenceDiagram', 'A->>B: job', 'activate B', 'B-->>A: done', 'deactivate B'].join('\n')
      )
      const shorthand = renderMermaidDiagram(
        ['sequenceDiagram', 'A->>+B: job', 'B-->>-A: done'].join('\n')
      )

      expect(shorthand.supported).toBe(true)
      expect(shorthand.nodeCount).toBe(2)
      expect(shorthand.edgeCount).toBe(2)
      expect(shorthand.notice).toBeUndefined()

      const expBars = getActivationBars(decodeSvg(explicit.dataUri))
      const shortBars = getActivationBars(decodeSvg(shorthand.dataUri))
      expect(shortBars).toEqual(expBars)
    })

    it('renders nested activations on the same actor with distinct horizontal depth offsets', () => {
      const res = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'A->>+B: outer',
          'C->>+B: inner',
          'B-->>-C: inner done',
          'B-->>-A: outer done'
        ].join('\n')
      )
      const svg = decodeSvg(res.dataUri)

      expect(res.supported).toBe(true)
      expect(res.nodeCount).toBe(3)
      expect(res.edgeCount).toBe(4)
      expect(res.notice).toBeUndefined()

      const bars = getActivationBars(svg)
      expect(bars).toHaveLength(2)

      const outer = bars.find((b) => b.actor === 'B' && b.depth === 0)
      const inner = bars.find((b) => b.actor === 'B' && b.depth === 1)
      expect(outer).toBeDefined()
      expect(inner).toBeDefined()

      // Nested bar is offset horizontally to the right and vertically spans inside the outer bar
      expect(inner!.x).toBeCloseTo(outer!.x + 6, 1)
      expect(inner!.y).toBeGreaterThan(outer!.y)
      expect(inner!.y + inner!.h).toBeLessThan(outer!.y + outer!.h)
    })

    it('supports cross-participant activation chains (with and without colons), aliases, and unclosed activation fallback', () => {
      const chain = renderMermaidDiagram(
        ['sequenceDiagram', 'A->>+B', 'B->>+C', 'C-->>-B', 'B-->>-A'].join('\n')
      )
      const chainSvg = decodeSvg(chain.dataUri)

      expect(chain.supported).toBe(true)
      expect(chain.nodeCount).toBe(3)
      expect(chain.edgeCount).toBe(4)
      expect(chain.notice).toBeUndefined()

      const chainBars = getActivationBars(chainSvg)
      expect(chainBars).toHaveLength(2)
      const barB = chainBars.find((b) => b.actor === 'B')!
      const barC = chainBars.find((b) => b.actor === 'C')!
      expect(barB).toBeDefined()
      expect(barC).toBeDefined()
      expect(barC.y).toBeGreaterThan(barB.y)
      expect(barC.y + barC.h).toBeLessThan(barB.y + barB.h)

      const unclosed = renderMermaidDiagram(
        [
          'sequenceDiagram',
          'participant S as Server',
          'Client->>S: connect',
          'activate S',
          'S->>Worker: dispatch'
        ].join('\n')
      )
      const unclosedSvg = decodeSvg(unclosed.dataUri)
      expect(unclosed.supported).toBe(true)
      expect(unclosed.notice).toBeUndefined()

      const unclosedBars = getActivationBars(unclosedSvg)
      expect(unclosedBars).toHaveLength(1)
      expect(unclosedBars[0].actor).toBe('S')
      expect(unclosedBars[0].h).toBeGreaterThanOrEqual(16)
      expect(unclosedBars[0].y + unclosedBars[0].h).toBeLessThan(unclosed.height)
    })
  })
})
