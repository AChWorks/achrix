import { createInertiaApp } from '@inertiajs/react'
import { createRoot } from 'react-dom/client'
import Management from './pages/Management'
import '../css/app.css'

void createInertiaApp({
  resolve: (name) => {
    if (name === 'Management') return Management
    throw new Error('Unknown AChrix management page')
  },
  setup({ el, App, props }) {
    createRoot(el).render(<App {...props} />)
  },
})
