import React, { act } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { beforeEach, afterEach, test, expect, vi } from 'vitest';
import App from '../src/App';
const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), save: vi.fn() }));
vi.mock('@tauri-apps/plugin-opener', () => ({ openPath: vi.fn() }));
const account = { email: 'first@example.invalid' };
const folders = [{ name: 'Входящие', rawPath: 'INBOX', specialUse: 'inbox', total: 1, unseen: 0 }, { name: 'Другие', rawPath: 'Other', total: 1, unseen: 0 }];
const message = (subject: string) => ({ uid: 7, subject, fromAddress: 'sender@example.invalid', fromName: 'Sender', date: 1, seen: true, flagged: false, labels: [], attachments: [], bodyText: subject });
const page = (subject: string) => ({ uidValidity: 1, items: [message(subject)], total: 1, unseen: 0 });
const deferred = () => { let resolve!: (v: any) => void; const promise = new Promise(r => { resolve = r; }); return { promise, resolve }; };
let root: Root, element: HTMLDivElement;
let responses: Record<string, (args: any) => any>;
async function settle() { await act(async () => { await new Promise(r => setTimeout(r, 0)); }); }
async function mount() { await act(async () => { root.render(<App />); }); await settle(); }
async function click(text: string) { const button = [...element.querySelectorAll('button')].find(b => !b.disabled && b.textContent?.includes(text)); expect(button, text).toBeTruthy(); await act(async () => { button!.click(); }); await settle(); }
async function openFirst() { await act(async () => { (element.querySelector('article') as HTMLElement).click(); }); await settle(); }
beforeEach(() => {
  (globalThis as any).IS_REACT_ACT_ENVIRONMENT = true;
  element = document.createElement('div'); document.body.append(element); root = createRoot(element);
  responses = {
    get_account: () => account, get_cached_folders: () => [], get_cached_labels: () => [],
    list_folders: () => folders, list_labels: () => [{ name: 'Метка', count: 1 }],
    list_messages: (a) => page(a.rawPath), get_cached_messages: () => null,
    search_cached_messages: () => ({ items: [], total: 0, unseen: 0 }),
    get_message: () => message('Первое'), prepare_forward_attachments: () => [],
  };
  invoke.mockReset(); invoke.mockImplementation(async (name, args) => responses[name]?.(args));
  listen.mockReset(); listen.mockResolvedValue(() => {});
});
afterEach(async () => { await act(async () => root.unmount()); element.remove(); });
test('cached startup still obtains current server state', async () => {
  responses.get_cached_folders = () => folders; responses.get_cached_messages = () => page('old cache');
  await mount(); expect(invoke.mock.calls.some(([n]) => n === 'list_messages')).toBe(true); expect(element.textContent).toContain('INBOX');
});
test('late old folder response cannot replace the current view or action target', async () => {
  const old = deferred(); let count = 0;
  responses.list_messages = (a) => a.rawPath === 'INBOX' && ++count === 1 ? old.promise : page(a.rawPath);
  await mount(); await click('Другие');
  await act(async () => old.resolve(page('stale inbox'))); await settle();
  expect(element.textContent).toContain('Other'); expect(element.textContent).not.toContain('stale inbox');
  await act(async () => (element.querySelector('article .star') as HTMLElement).click());
  const args = invoke.mock.calls.find(([n]) => n === 'apply_message_action')?.[1];
  expect(args.rawPath).toBe('Other'); expect(args.context.accountEmail).toBe(account.email);
});
test('an empty label cache is followed by a server query', async () => {
  await mount(); invoke.mockClear(); await click('Метка');
  expect(invoke.mock.calls.some(([n, a]) => n === 'list_messages' && a.label === 'Метка')).toBe(true);
});
test('late message detail cannot enter another folder', async () => {
  await mount(); const detail = deferred(); responses.get_message = () => detail.promise;
  await openFirst(); await click('Другие'); await act(async () => detail.resolve(message('stale detail'))); await settle();
  expect(element.querySelector('.reader')).toBeNull();
});
test('a new forward replaces the previous compose fields', async () => {
  await mount(); await openFirst(); await click('Переслать');
  expect((element.querySelector('input[placeholder="Тема"]') as HTMLInputElement).value).toBe('Fwd: Первое');
  responses.get_message = () => message('Второе'); await click('Другие'); await openFirst(); await click('Переслать');
  expect((element.querySelector('input[placeholder="Тема"]') as HTMLInputElement).value).toBe('Fwd: Второе');
});
test('late cache cannot replace a completed network response', async () => {
  const cached = deferred(); responses.get_cached_messages = () => cached.promise;
  await mount(); await act(async () => cached.resolve(page('obsolete cache'))); await settle();
  expect(element.textContent).toContain('INBOX'); expect(element.textContent).not.toContain('obsolete cache');
});
test('failed action from old folder cannot roll back the new folder', async () => {
  await mount(); let reject!: (reason: string) => void;
  responses.apply_message_action = () => new Promise((_r, fail) => { reject = fail; });
  await act(async () => (element.querySelector('article .star') as HTMLElement).click());
  await click('Другие'); await act(async () => reject('failed')); await settle();
  expect(element.textContent).toContain('Other'); expect(element.querySelector('.message-list')?.textContent).not.toContain('INBOX');
});
test('account change closes an existing draft and restarts the same-folder watch', async () => {
  await mount(); await click('Написать');
  await act(async () => (element.querySelector('[aria-label="Настройки аккаунта"]') as HTMLElement).click());
  await click('Сменить аккаунт');
  await act(async () => {
    const input = element.querySelector('.account-overlay input[type=email]') as HTMLInputElement;
    const password = element.querySelector('.account-overlay input[type=password]') as HTMLInputElement;
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    set.call(input, 'second@example.invalid'); input.dispatchEvent(new Event('input', { bubbles: true }));
    set.call(password, 'synthetic'); password.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => element.querySelector('.account-overlay form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
  await settle(); expect(element.querySelector('.compose')).toBeNull();
  expect(invoke.mock.calls.some(([n,a]) => n === 'watch_folder' && a.accountEmail === 'second@example.invalid')).toBe(true);
});
const setInput = (selector: string, value: string) => act(async () => {
  const input = element.querySelector(selector) as HTMLInputElement;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});
test('a letter being sent keeps its composer, frozen, until the answer', async () => {
  const sent = deferred(); responses.send_message = () => sent.promise;
  await mount(); await click('Написать'); await setInput('input[placeholder="Кому"]', 'to@example.invalid');
  await click('Отправить');
  const recipient = () => element.querySelector('input[placeholder="Кому"]') as HTMLInputElement | null;
  expect(recipient()!.disabled).toBe(true);
  expect(element.querySelector('.compose-editor')!.getAttribute('contenteditable')).toBe('false');
  await click('Написать');
  expect(element.querySelectorAll('.compose').length).toBe(1); expect(recipient()!.value).toBe('to@example.invalid');
  expect(element.textContent).toContain('Письмо ещё отправляется');
  await act(async () => sent.resolve(undefined)); await settle();
  expect(element.querySelector('.compose')).toBeNull();
  await click('Написать'); expect(recipient()!.value).toBe('');
});
test('the account cannot be changed while a letter is on its way: its answer still reaches the composer', async () => {
  let fail!: (reason: string) => void; responses.send_message = () => new Promise((_resolve, reject) => { fail = reject; });
  await mount(); await click('Написать'); await setInput('input[placeholder="Кому"]', 'to@example.invalid');
  await click('Отправить');
  await act(async () => (element.querySelector('[aria-label="Настройки аккаунта"]') as HTMLElement).click());
  await click('Сменить аккаунт');
  expect(element.querySelector('.account-overlay')).toBeNull();
  expect(element.textContent).toContain('Письмо ещё отправляется');
  await act(async () => fail('SEND_OUTCOME_UNKNOWN: Письмо могло уйти')); await settle();
  expect(element.querySelector('.compose .error')!.textContent).toBe('Письмо могло уйти');
  expect((element.querySelector('input[placeholder="Кому"]') as HTMLInputElement).value).toBe('to@example.invalid');
});
test('an account change that finishes while a letter is on its way leaves its composer', async () => {
  const replaced = deferred(); responses.replace_account = () => replaced.promise; responses.save_account = () => replaced.promise;
  let fail!: (reason: string) => void; responses.send_message = () => new Promise((_resolve, reject) => { fail = reject; });
  await mount(); await click('Написать'); await setInput('input[placeholder="Кому"]', 'to@example.invalid');
  await act(async () => (element.querySelector('[aria-label="Настройки аккаунта"]') as HTMLElement).click());
  await click('Сменить аккаунт');
  await setInput('.account-overlay input[type=email]', 'second@example.invalid');
  await setInput('.account-overlay input[type=password]', 'synthetic');
  await act(async () => element.querySelector('.account-overlay form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
  await click('Отмена'); expect(element.querySelector('.account-overlay')).toBeNull();
  await click('Отправить');
  await act(async () => replaced.resolve({ email: 'second@example.invalid' })); await settle();
  expect((element.querySelector('input[placeholder="Кому"]') as HTMLInputElement).value).toBe('to@example.invalid');
  await act(async () => fail('SEND_OUTCOME_UNKNOWN: Письмо могло уйти')); await settle();
  expect(element.querySelector('.compose .error')!.textContent).toBe('Письмо могло уйти');
});
test('a send that got no answer is reported as possibly delivered and stays open', async () => {
  responses.send_message = () => Promise.reject('SEND_OUTCOME_UNKNOWN: Письмо могло уйти');
  await mount(); await click('Написать'); await setInput('input[placeholder="Кому"]', 'to@example.invalid');
  await click('Отправить');
  expect(element.querySelector('.compose .error')!.textContent).toBe('Письмо могло уйти');
  expect((element.querySelector('input[placeholder="Кому"]') as HTMLInputElement).disabled).toBe(false);
});
test('an emptied reply is sent empty, not with the quoted original', async () => {
  let outgoing: any; responses.send_message = (args) => { outgoing = args.outgoing; };
  await mount(); await openFirst(); await click('Ответить');
  await act(async () => { element.querySelector('.compose-editor')!.innerHTML = ''; });
  await click('Отправить');
  expect(outgoing.html).toBe(''); expect(outgoing.text ?? '').not.toContain('Первое');
});
