// SPDX-License-Identifier: MPL-2.0
import { FluentBundle, FluentResource, type FluentVariable } from '@fluent/bundle'

export type LanguageSource = { locale: string; source: string }
export type Translate = (key: string, args?: Record<string, FluentVariable>) => string

// The server provides the selected installed catalog followed by its
// fallback. Never merge messages into a bundle of a different locale.
export function translator(sources: LanguageSource[]): Translate {
  const bundles = sources.map(({locale,source}) => {
    const bundle = new FluentBundle(locale)
    const errors = bundle.addResource(new FluentResource(source))
    if (errors.length) console.warn('AChrix interface catalog:', locale, errors)
    return bundle
  })
  return (key,args) => {
    for (const bundle of bundles) {
      const pattern = bundle.getMessage(key)?.value
      if (pattern === null || pattern === undefined) continue
      const errors: Error[] = []
      const result = bundle.formatPattern(pattern,args,errors)
      if (!errors.length) return result
    }
    return key
  }
}
