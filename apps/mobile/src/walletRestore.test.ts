import assert from 'node:assert/strict'
import { test } from 'node:test'

import { parseRestoreInfo, phraseProblem, phraseWords } from './walletRestore.ts'

// The BIP 39 test vector, never a real wallet.
const PHRASE = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about'

test('pasted phrases are cleaned the way the node cleans them', () => {
  assert.deepEqual(phraseWords(PHRASE), PHRASE.split(' '))
  assert.equal(phraseWords(' 1. Abandon 2) abandon,\nabandon abandon abandon abandon abandon abandon abandon abandon abandon ABOUT ').join(' '), PHRASE)
  assert.deepEqual(phraseWords(''), [])
})

test('phrase problems name a position, never a typed word', () => {
  assert.equal(phraseProblem(PHRASE), null)
  assert.equal(phraseProblem(''), 'Enter your recovery phrase.')
  assert.match(phraseProblem('abandon abandon') ?? '', /This has 2\./)
  const typo = phraseProblem(PHRASE.replace('about', 'aboutx')) ?? ''
  assert.match(typo, /^Word 12 /)
  assert.doesNotMatch(typo, /aboutx/)
  assert.match(phraseProblem(PHRASE.replace('about', 'abandon')) ?? '', /do not form a valid recovery phrase/)
  assert.equal(phraseProblem('abandon '.repeat(23) + 'art'), null)
})

test('restore info parses and asks for confirmation when unsure', () => {
  const info = parseRestoreInfo({
    pending: false,
    restored: true,
    state: 'setup',
    network: 'testnet4',
    confirmReplace: false,
    current: { balanceSats: 0, transactions: 0, listings: 0, hasPassphrase: false, backupConfirmed: false }
  })
  assert.equal(info.confirmReplace, false)
  assert.equal(info.restored, true)
  assert.equal(parseRestoreInfo({ state: 'unlocked' }).confirmReplace, true)
  assert.equal(parseRestoreInfo({ state: 'bogus' }).state, 'setup')
  assert.throws(() => parseRestoreInfo(null))
})
