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
