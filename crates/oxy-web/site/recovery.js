// A single local recovery slot. IndexedDB writes the whole snapshot in one
// transaction, and a stale tab cannot discard a newer snapshot.
const key = 'latest';

export function openRecovery() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open('oxybrush-web', 1);
        request.onupgradeneeded = () => request.result.createObjectStore('recovery');
        request.onerror = () => reject(request.error);
        request.onblocked = () => reject(new Error('Close the other OxyBrush tab to enable recovery.'));
        request.onsuccess = () => resolve(new Recovery(request.result));
    });
}

class Recovery {
    constructor(database) {
        this.database = database;
    }

    read() {
        return this.transaction('readonly', (_store, current) => current);
    }

    save(snapshot) {
        return this.transaction('readwrite', (store, current) => {
            if (current && current.time > snapshot.time) return current;
            store.put(snapshot, key);
            return snapshot;
        });
    }

    discard(id) {
        return this.transaction('readwrite', (store, current) => {
            if (current?.id !== id) return current;
            store.delete(key);
            return undefined;
        });
    }

    transaction(mode, operation) {
        return new Promise((resolve, reject) => {
            const transaction = this.database.transaction('recovery', mode);
            const store = transaction.objectStore('recovery');
            const request = store.get(key);
            let result;
            request.onsuccess = () => {
                try {
                    result = operation(store, request.result);
                } catch (error) {
                    transaction.abort();
                    reject(error);
                }
            };
            transaction.oncomplete = () => resolve(result);
            transaction.onabort = () => reject(transaction.error || new Error('Recovery storage was interrupted.'));
        });
    }
}
