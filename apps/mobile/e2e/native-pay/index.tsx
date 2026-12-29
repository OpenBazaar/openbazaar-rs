// Test page that mounts the phone order payment screen (NativeOrderPayment)
// with react-native-web, against the same paired node the shop uses.
import { useEffect, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { ScrollView, Text, View } from 'react-native'
import { fetchOrder, type BuyerOrder } from '../../src/catalog'
import { NodePaymentsProvider } from '../../src/marketplace/NodePayments'
import { NativeOrderPayment } from '../../src/NativePayments'

function Screen() {
  const id = new URLSearchParams(location.search).get('order') ?? ''
  const [order, setOrder] = useState<BuyerOrder | null>(null)
  const [error, setError] = useState('')
  useEffect(() => {
    if (!id) {
      setError('Missing order id')
      return
    }
    void fetchOrder(id).then(setOrder, e => setError(e instanceof Error ? e.message : 'Order unavailable'))
  }, [id])
  if (error) return <Text>{error}</Text>
  if (!order) return <Text>Loading the order</Text>
  return (
    <NodePaymentsProvider activeWallet onWallet={() => undefined}>
      <ScrollView contentContainerStyle={{ padding: 16 }}>
        <View>
          <Text>{order.seller}</Text>
          <NativeOrderPayment initial={order} />
        </View>
      </ScrollView>
    </NodePaymentsProvider>
  )
}

createRoot(document.getElementById('root')!).render(<Screen />)
