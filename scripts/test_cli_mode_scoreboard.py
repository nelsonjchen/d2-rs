#!/usr/bin/env python3
import copy
import importlib.util
from pathlib import Path
import unittest
spec=importlib.util.spec_from_file_location('score',Path(__file__).with_name('cli-mode-scoreboard.py'))
score=importlib.util.module_from_spec(spec);spec.loader.exec_module(score)

class OriginalInventory(unittest.TestCase):
    suite='export'
    def setUp(self):
        self.calls=[]
        for test,count in score.original_names(self.suite).items():
            for i in range(count):
                self.calls.append(dict(test=test,call=len(self.calls),input=dict(directory='/unused',args=[],env=[],canceled=False,files={}),result=dict(error='',stdout='svg',files={})))
        self.results=[copy.deepcopy(c['result']) for c in self.calls]
    def test_exact(self):
        self.assertTrue(all(r['outcome']=='match' for r in score.compare(self.suite, self.calls,self.results)))
    def test_missing_extra_duplicate(self):
        for calls in [self.calls[:-1],self.calls+[self.calls[0]],self.calls[:-1]+[self.calls[0]]]:
            with self.assertRaises(AssertionError):score.compare(self.suite, calls,self.results)
    def test_no_empty_native_pass(self):
        self.assertTrue(all(r['outcome']=='mismatch' for r in score.compare(self.suite, self.calls,[])))
    def test_all_result_fields_matter(self):
        for key,value in [('error','failure'),('stdout','different'),('files',{'extra.svg':{}})]:
            results=copy.deepcopy(self.results);results[0][key]=value
            self.assertEqual(score.compare(self.suite, self.calls,results)[0]['outcome'],'mismatch')
    def test_expected_data_rejected(self):
        self.calls[0]['input']['result']=self.results[0]
        with self.assertRaises(AssertionError):score.compare(self.suite, self.calls,self.results)

    def test_witness_does_not_credit_original_function(self):
        self.assertEqual(set(score.SUITES[self.suite]), {'TestUnsupportedStdoutFormatDoesNotWrite',
            'TestUnknownOutputExtensionUsesSVG', 'TestD2rsOutputSelectionWitnesses'})
        self.assertEqual(len(self.calls),16)

class NetworkInventory(OriginalInventory):
    suite='network'

    def test_witness_does_not_credit_original_function(self):
        self.assertEqual(len(self.calls), 2)
