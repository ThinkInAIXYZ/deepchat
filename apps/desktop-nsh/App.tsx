import { mount } from 'nsh'
import { installNshApiBridge } from './src/api'
import { AppShell } from './src/shell/AppShell'

installNshApiBridge()

export function App() {
  return <AppShell />
}

mount(() => <App />)
