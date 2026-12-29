// NativeOrderPayment copies addresses through expo-clipboard. The payment
// tests never tap Copy, and expo-clipboard does not bundle for the browser.
export async function setStringAsync(_value: string) {
  return true
}
