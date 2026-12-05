export interface DocumentInput<Metadata extends Record<string, any> = Record<string, any>> {
  pageContent: string
  metadata?: Metadata
  id?: string
}

export interface DocumentInterface<Metadata extends Record<string, any> = Record<string, any>> {
  pageContent: string
  metadata: Metadata
  id?: string
}

export class Document<Metadata extends Record<string, any> = Record<string, any>>
  implements DocumentInput<Metadata>, DocumentInterface<Metadata>
{
  pageContent: string
  metadata: Metadata
  id?: string

  constructor(fields: DocumentInput<Metadata>) {
    this.pageContent = fields.pageContent
    this.metadata = fields.metadata ?? ({} as Metadata)
    this.id = fields.id
  }
}

export abstract class BaseDocumentTransformer {
  abstract transformDocuments(documents: Document[], options?: any): Promise<Document[]>

  invoke?(input: Document[], options?: any): Promise<Document[]>
}
